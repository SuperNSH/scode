//! Cursor-based capabilities: syntax queries (highlight / folds /
//! brackets) and async LSP features delivered as
//! `PendingRequest<T>` + `AppEvent::Completed` (stale dropped).

use crate::App;
use crate::project::{apply_edits_locked, doc_locked};
use crate::state::{AppState, DocEntry};
use crate::types::{
    CancelSignal, CompletedResult, DocHandle, EditOrigin, PendingRequest, RawCompleted,
    RenameReport,
};
use scode_lsp::client::Client;
use scode_lsp::features::{
    CodeActionOut, CompletionOut, DiagnosticOut, HoverOut, IncomingTextEdit, LocationOut,
    PlannedOp, uri_to_path,
};
use scode_lsp::positions::encoded_range_to_line_col_range;
use scode_proto::{
    ByteRange, ErrorCode, LineCol, LineColRange, RequestId, Revision, ScodeError, ScodeResult,
    TextEdit,
};
use scode_syntax::TokenBatch;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::mpsc;
use std::time::Duration;

struct DeltaCursor<'a> {
    ascii: bool,
    chars: std::str::CharIndices<'a>,
    next: Option<(usize, char)>,
    cur_byte: usize,
    cur16: usize,
    row: usize,
    column: usize,
}

impl<'a> DeltaCursor<'a> {
    fn new(text: &'a str) -> Self {
        let mut chars = text.char_indices();
        let next = chars.next();
        Self {
            ascii: text.is_ascii(),
            chars,
            next,
            cur_byte: 0,
            cur16: 0,
            row: 0,
            column: 0,
        }
    }

    fn advance_to(&mut self, text: &str, target16: usize) -> ScodeResult<usize> {
        if self.ascii {
            if target16 > text.len() {
                return Err(ScodeError::out_of_bounds(format!(
                    "utf16 offset {target16} exceeds string utf16 length {}",
                    text.len()
                )));
            }
            let seg = &text.as_bytes()[self.cur_byte..target16];
            let nls = memchr::memchr_iter(b'\n', seg).count();
            if nls > 0 {
                self.row += nls;
                let last = memchr::memrchr(b'\n', seg).unwrap_or(seg.len().saturating_sub(1));
                self.column = seg.len() - (last + 1);
            } else {
                self.column += seg.len();
            }
            self.cur_byte = target16;
            self.cur16 = target16;
            return Ok(target16);
        }
        while self.cur16 < target16 {
            let Some((idx, ch)) = self.next else {
                return Err(ScodeError::out_of_bounds(format!(
                    "utf16 offset {target16} exceeds string utf16 length {}",
                    text.encode_utf16().count()
                )));
            };
            let width = ch.len_utf16();
            if self.cur16 + width > target16 {
                return Err(ScodeError::invalid_range(format!(
                    "utf16 offset {target16} splits a surrogate pair"
                )));
            }
            if ch == '\n' {
                self.row += 1;
                self.column = 0;
            } else {
                self.column += ch.len_utf8();
            }
            self.cur16 += width;
            self.cur_byte = idx + ch.len_utf8();
            self.next = self.chars.next();
        }
        Ok(self.cur_byte)
    }
}

fn input_edits_for_delta_evolving(
    pre_text: &str,
    edits: &[TextEdit],
) -> ScodeResult<Vec<scode_syntax::InputEdit>> {
    let mut evolving = pre_text.to_string();
    let mut shift_utf16: i64 = 0;
    let mut out: Vec<scode_syntax::InputEdit> = Vec::new();
    for edit in edits {
        if edit.is_noop() {
            continue;
        }
        let start16 = i64::from(edit.start_utf16)
            .checked_add(shift_utf16)
            .and_then(|v| usize::try_from(v).ok())
            .ok_or_else(|| ScodeError::new(ErrorCode::Parse, "syntax edit offset overflow"))?;
        let end16 = i64::from(edit.end_utf16)
            .checked_add(shift_utf16)
            .and_then(|v| usize::try_from(v).ok())
            .ok_or_else(|| ScodeError::new(ErrorCode::Parse, "syntax edit offset overflow"))?;
        let start_byte = scode_doc::utf16_to_byte_in_str(&evolving, start16)?;
        let end_byte = scode_doc::utf16_to_byte_in_str(&evolving, end16)?;
        let range = ByteRange {
            start: u32::try_from(start_byte).map_err(|_| {
                ScodeError::new(ErrorCode::Parse, "syntax edit byte offset overflow")
            })?,
            end: u32::try_from(end_byte).map_err(|_| {
                ScodeError::new(ErrorCode::Parse, "syntax edit byte offset overflow")
            })?,
        };
        out.push(scode_syntax::input_edit(&evolving, range, &edit.new_text)?);
        evolving.replace_range(start_byte..end_byte, &edit.new_text);
        let new16 = i64::try_from(edit.new_text.encode_utf16().count()).unwrap_or(i64::MAX);
        let old16 = i64::from(edit.end_utf16) - i64::from(edit.start_utf16);
        shift_utf16 = shift_utf16.saturating_add(new16.saturating_sub(old16));
    }
    Ok(out)
}

/// Converts a `DocDelta`'s UTF-16 edits (pre-edit coordinates,
/// ascending) into sequential byte-based `InputEdit`s for
/// `Document::edited` in one forward pass over the pre-edit
/// text (no evolving clone): a UTF-16 cursor maps offsets to
/// bytes while a running row/column tracks tree-sitter points,
/// and a cumulative byte shift maps pre-edit bytes into the
/// evolving text each edit sees. Non-ascending input falls
/// back to the evolving-text conversion. Insertions have
/// `start_byte == old_end_byte`.
pub(crate) fn input_edits_for_delta(
    pre_text: &str,
    edits: &[TextEdit],
) -> ScodeResult<Vec<scode_syntax::InputEdit>> {
    let mut prev_end: Option<u32> = None;
    let mut ascending = true;
    for edit in edits {
        if edit.is_noop() {
            continue;
        }
        if edit.end_utf16 < edit.start_utf16 || prev_end.is_some_and(|p| edit.start_utf16 < p) {
            ascending = false;
            break;
        }
        prev_end = Some(edit.end_utf16);
    }
    if !ascending {
        return input_edits_for_delta_evolving(pre_text, edits);
    }
    // why: scode-syntax does not re-export tree_sitter::Point, so points are mutated on a blank InputEdit template.
    let blank = scode_syntax::input_edit("", ByteRange { start: 0, end: 0 }, "")?;
    let mut cursor = DeltaCursor::new(pre_text);
    let mut byte_shift: i64 = 0;
    let mut out: Vec<scode_syntax::InputEdit> = Vec::with_capacity(edits.len());
    for edit in edits {
        if edit.is_noop() {
            continue;
        }
        let pre_start = cursor.advance_to(pre_text, edit.start_utf16 as usize)?;
        let start_row = cursor.row;
        let start_column = cursor.column;
        let pre_end = cursor.advance_to(pre_text, edit.end_utf16 as usize)?;
        let old_end_row = cursor.row;
        let old_end_column = cursor.column;
        let mut new_row = start_row;
        let mut new_column = start_column;
        for ch in edit.new_text.chars() {
            if ch == '\n' {
                new_row += 1;
                new_column = 0;
            } else {
                new_column += ch.len_utf8();
            }
        }
        let ev_start_s = i64::try_from(pre_start)
            .unwrap_or(i64::MAX)
            .saturating_add(byte_shift);
        let ev_end_s = i64::try_from(pre_end)
            .unwrap_or(i64::MAX)
            .saturating_add(byte_shift);
        let ev_start = u32::try_from(ev_start_s)
            .map_err(|_| ScodeError::new(ErrorCode::Parse, "syntax edit byte offset overflow"))?
            as usize;
        let ev_end = u32::try_from(ev_end_s)
            .map_err(|_| ScodeError::new(ErrorCode::Parse, "syntax edit byte offset overflow"))?
            as usize;
        let new_end = ev_start
            .checked_add(edit.new_text.len())
            .ok_or_else(|| ScodeError::new(ErrorCode::Parse, "syntax edit byte offset overflow"))?;
        u32::try_from(new_end)
            .map_err(|_| ScodeError::new(ErrorCode::Parse, "syntax edit byte offset overflow"))?;
        let mut ie = blank;
        ie.start_byte = ev_start;
        ie.old_end_byte = ev_end;
        ie.new_end_byte = new_end;
        ie.start_position.row = start_row;
        ie.start_position.column = start_column;
        ie.old_end_position.row = old_end_row;
        ie.old_end_position.column = old_end_column;
        ie.new_end_position.row = new_row;
        ie.new_end_position.column = new_column;
        out.push(ie);
        let added = i64::try_from(edit.new_text.len()).unwrap_or(i64::MAX);
        let removed = i64::try_from(pre_end - pre_start).unwrap_or(i64::MAX);
        byte_shift = byte_shift.saturating_add(added.saturating_sub(removed));
        cursor.row = new_row;
        cursor.column = new_column;
    }
    Ok(out)
}

fn ensure_syntax(entry: &mut DocEntry, registry: &scode_syntax::Registry) -> ScodeResult<()> {
    if !entry.syntax_stale {
        return Ok(());
    }
    entry.syntax_stale = false;
    if entry.syntax.is_none() {
        return Ok(());
    }
    let text = entry.doc.text();
    let lang_id = entry.syntax_language_id;
    let needs_fresh = match entry.syntax.as_mut() {
        Some(doc) => doc.reparse_skip_changed_ranges(&text).is_err(),
        None => false,
    };
    if needs_fresh {
        entry.syntax =
            lang_id.and_then(|id| scode_syntax::Document::open(registry, id, &text).ok());
    }
    Ok(())
}

pub(crate) fn not_found(what: &str) -> ScodeError {
    ScodeError::new(ErrorCode::NotFound, format!("{what} not found"))
}

/// Pre-validated plan actions (two-phase: validate all, then apply).
enum PreparedAction {
    EditOpen {
        doc: DocHandle,
        edits: Vec<TextEdit>,
        /// Pre-edit mirror text + dirty flag, for inverse-edit
        /// rollback (W15 M2).
        pre_text: String,
        was_dirty: bool,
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

/// Applies an LSP `ApplyPlan` atomically from the app's side,
/// scoped to `project` (W15 L8): open documents through the
/// mirror (`apply_edits`), closed files through the workspace
/// fs (encoding-preserving). All validation happens before
/// the first mutation; a mid-apply failure rolls back every
/// applied action in reverse, including open mirrors via
/// inverse edits (W15 M2).
pub(crate) fn apply_plan_locked(
    state: &mut AppState,
    project: crate::types::ProjectHandle,
    plan: &scode_lsp::features::ApplyPlan,
    origin: EditOrigin,
) -> ScodeResult<RenameReport> {
    // W18-L5: re-check containment at the app layer for
    // EVERY op (closed-file Create/Delete/Rename/Edit were
    // unchecked; a buggy/cross-project server plan could
    // write or trash outside the issuing project). Plans
    // are built in scode-lsp under a PathPolicy, but the app
    // is the enforcement boundary that owns the project.
    let project_root = state
        .projects
        .get(&project)
        .map(|p| p.root.clone())
        .ok_or_else(|| not_found("project"))?;
    let mut prepared: Vec<PreparedAction> = Vec::new();
    let mut report = RenameReport::default();
    for op in plan.ops() {
        match op {
            PlannedOp::Edit {
                uri,
                version,
                edits_desc,
                position_encoding,
            } => {
                let path = uri_to_path(uri)?;
                let path_c = crate::resolve_inside(&project_root, &path)?;
                // W15 L8: scope the open-doc lookup to the
                // issuing project. Pre-fix this searched ALL
                // projects by path, so nested/overlapping
                // projects could apply a plan to the wrong
                // project's document.
                let open = state
                    .docs
                    .values()
                    .find(|d| d.project == project && d.path == path_c)
                    .map(|d| d.handle);
                if let Some(doc) = open {
                    let entry = state.docs.get(&doc).ok_or_else(|| not_found("document"))?;
                    if entry.doc.pending() {
                        return Err(ScodeError::conflict(
                            "plan edit for a document with pending editor edits",
                        ));
                    }
                    if let Some(expected) = version {
                        let current = i32::try_from(entry.doc.revision().as_u64())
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
                    let open_coords = (*position_encoding == scode_lsp::PositionEncoding::Utf8)
                        .then(|| scode_doc::DocCoords::new(&entry.doc.text()));
                    let mut prev_end = 0u32;
                    for (range, new_text) in &pairs {
                        let range = match &open_coords {
                            Some(c) => {
                                encoded_range_to_line_col_range(*range, c, *position_encoding)?
                            }
                            None => *range,
                        };
                        let s = entry.doc.line_col_to_utf16(range.start)?;
                        let en = entry.doc.line_col_to_utf16(range.end)?;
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
                    prepared.push(PreparedAction::EditOpen {
                        doc,
                        edits,
                        pre_text: entry.doc.text(),
                        was_dirty: entry.doc.is_dirty(),
                    });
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
                        let range =
                            encoded_range_to_line_col_range(e.range, &coords, *position_encoding)?;
                        let s = coords.line_col_to_byte(range.start)? as usize;
                        let en = coords.line_col_to_byte(range.end)? as usize;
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
                    if scode_workspace::decode(&new_bytes).text != templ.text {
                        return Err(ScodeError::new(
                            ErrorCode::Encoding,
                            format!(
                                "plan edit for {} contains characters its encoding cannot store",
                                path.display()
                            ),
                        ));
                    }
                    prepared.push(PreparedAction::EditClosed {
                        path: path_c,
                        new_bytes,
                        original,
                    });
                }
            }
            PlannedOp::Create { uri } => {
                let path_c = crate::resolve_inside(&project_root, &uri_to_path(uri)?)?;
                if state.fs.metadata(&path_c).is_ok() {
                    return Err(ScodeError::conflict(format!(
                        "file already exists: {}",
                        path_c.display()
                    )));
                }
                prepared.push(PreparedAction::Create { path: path_c });
            }
            PlannedOp::Delete { uri } => {
                let path_c = crate::resolve_inside(&project_root, &uri_to_path(uri)?)?;
                let bytes = state.fs.read(&path_c, crate::project::MAX_DOC_BYTES)?;
                prepared.push(PreparedAction::Delete {
                    path: path_c,
                    original: bytes.as_slice().to_vec(),
                });
            }
            PlannedOp::Rename { old_uri, new_uri } => {
                let from = crate::resolve_inside(&project_root, &uri_to_path(old_uri)?)?;
                let to = crate::resolve_inside(&project_root, &uri_to_path(new_uri)?)?;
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
    // Apply phase with rollback of ALL applied actions in
    // reverse order (W15 M2). Pre-fix, rollback covered
    // closed-file actions only (`EditOpen` was a no-op), so a
    // mid-plan failure left open mirrors half-renamed.
    let mut applied: Vec<usize> = Vec::new();
    for (idx, action) in prepared.iter().enumerate() {
        let result: ScodeResult<()> = (|| match action {
            PreparedAction::EditOpen { doc, edits, .. } => {
                let applied_edits = apply_edits_locked(state, *doc, edits, origin)?;
                report.open_edits.push((*doc, applied_edits.clone()));
                report.edits_applied = report.edits_applied.saturating_add(applied_edits.len());
                Ok(())
            }
            PreparedAction::EditClosed {
                path, new_bytes, ..
            } => {
                state
                    .fs
                    .write_atomic(path, new_bytes, scode_workspace::WriteOptions::default())?;
                report.files_edited.push(path.clone());
                Ok(())
            }
            PreparedAction::Create { path } => {
                state
                    .fs
                    .create_new(path, b"", scode_workspace::WriteOptions::default())?;
                Ok(())
            }
            PreparedAction::Delete { path, .. } => {
                state.fs.remove(path, true)?;
                Ok(())
            }
            PreparedAction::Rename { from, to } => {
                state.fs.rename(from, to)?;
                Ok(())
            }
        })();
        if let Err(e) = result {
            // Roll back everything applied so far, in reverse.
            for done in applied.iter().rev() {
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
                    PreparedAction::EditOpen {
                        doc,
                        edits,
                        pre_text,
                        was_dirty,
                    } => {
                        if let Ok(inverse) = inverse_edits(pre_text, edits)
                            && apply_edits_locked(state, *doc, &inverse, origin).is_ok()
                            && !was_dirty
                            && let Some(entry) = state.docs.get_mut(doc)
                        {
                            // The Editor never saw the failed
                            // plan's edits; restore the clean
                            // saved state too (text-identical,
                            // revision advanced by apply+undo).
                            let rev = entry.doc.revision();
                            entry.doc.mark_saved(rev);
                        }
                    }
                }
            }
            return Err(e);
        }
        applied.push(idx);
    }
    Ok(report)
}

/// Inverse edits for `edits` applied to `pre_text`, expressed
/// in post-edit UTF-16 coordinates (ascending) so
/// `apply_edits_locked` can undo the batch (W15 M2).
pub(crate) fn inverse_edits(pre_text: &str, edits: &[TextEdit]) -> ScodeResult<Vec<TextEdit>> {
    let mut out: Vec<TextEdit> = Vec::new();
    let mut shift: i64 = 0;
    for edit in edits {
        if edit.is_noop() {
            continue;
        }
        let post_start = i64::from(edit.start_utf16) + shift;
        let new_len = i64::try_from(edit.new_text.encode_utf16().count()).unwrap_or(i64::MAX);
        let post_end = post_start + new_len;
        let start16 = u32::try_from(post_start)
            .map_err(|_| ScodeError::new(ErrorCode::Parse, "inverse edit offset overflow"))?;
        let end16 = u32::try_from(post_end)
            .map_err(|_| ScodeError::new(ErrorCode::Parse, "inverse edit offset overflow"))?;
        let orig_start = scode_doc::utf16_to_byte_in_str(
            pre_text,
            usize::try_from(edit.start_utf16)
                .map_err(|_| ScodeError::new(ErrorCode::Parse, "inverse edit offset overflow"))?,
        )?;
        let orig_end = scode_doc::utf16_to_byte_in_str(
            pre_text,
            usize::try_from(edit.end_utf16)
                .map_err(|_| ScodeError::new(ErrorCode::Parse, "inverse edit offset overflow"))?,
        )?;
        let original = pre_text
            .get(orig_start..orig_end)
            .ok_or_else(|| ScodeError::invalid_range("inverse edit slice out of bounds"))?;
        out.push(TextEdit {
            start_utf16: start16,
            end_utf16: end16,
            new_text: original.into(),
        });
        shift += new_len - (i64::from(edit.end_utf16) - i64::from(edit.start_utf16));
    }
    Ok(out)
}

/// Pre-apply snapshot of every path a plan touches, for
/// rollback when a later step fails outside the plan's own
/// atomic apply (W18-L4: `rename_file`'s move after a
/// successful `willRename` apply). Best-effort: unreadable
/// paths are skipped (the apply itself re-validates and
/// errors before mutating anything).
pub(crate) struct PlanSnapshot {
    /// Open docs the plan edits: (handle, pre-apply text,
    /// was-dirty), restored via inverse edits.
    open_pre: Vec<(DocHandle, String, bool)>,
    /// Closed files the plan edits or deletes: (path,
    /// original bytes), restored verbatim.
    closed_originals: Vec<(PathBuf, Vec<u8>)>,
    /// Files the plan creates (removed on rollback).
    creates: Vec<PathBuf>,
    /// Files the plan renames: (from, to), renamed back.
    renames: Vec<(PathBuf, PathBuf)>,
}

/// Captures `plan`'s pre-apply state under the caller's lock.
pub(crate) fn snapshot_plan_locked(
    state: &AppState,
    project: crate::types::ProjectHandle,
    plan: &scode_lsp::features::ApplyPlan,
) -> PlanSnapshot {
    let mut snap = PlanSnapshot {
        open_pre: Vec::new(),
        closed_originals: Vec::new(),
        creates: Vec::new(),
        renames: Vec::new(),
    };
    let mut closed_seen: Vec<PathBuf> = Vec::new();
    let remember_closed =
        |snap: &mut PlanSnapshot, seen: &mut Vec<PathBuf>, state: &AppState, path: PathBuf| {
            if seen.contains(&path) {
                return;
            }
            seen.push(path.clone());
            if let Ok(bytes) = state.fs.read(&path, crate::project::MAX_DOC_BYTES) {
                snap.closed_originals
                    .push((path, bytes.as_slice().to_vec()));
            }
        };
    for op in plan.ops() {
        match op {
            PlannedOp::Edit { uri, .. } => {
                let Ok(path_c) = uri_to_path(uri).map(|p| crate::canon(&p)) else {
                    continue;
                };
                let open = state
                    .docs
                    .values()
                    .find(|d| d.project == project && d.path == path_c)
                    .map(|d| d.handle);
                if let Some(handle) = open {
                    if !snap.open_pre.iter().any(|(h, _, _)| *h == handle)
                        && let Some(entry) = state.docs.get(&handle)
                    {
                        snap.open_pre
                            .push((handle, entry.doc.text(), entry.doc.is_dirty()));
                    }
                } else {
                    remember_closed(&mut snap, &mut closed_seen, state, path_c);
                }
            }
            PlannedOp::Create { uri } => {
                if let Ok(p) = uri_to_path(uri) {
                    snap.creates.push(crate::canon(&p));
                }
            }
            PlannedOp::Delete { uri } => {
                if let Ok(p) = uri_to_path(uri) {
                    remember_closed(&mut snap, &mut closed_seen, state, crate::canon(&p));
                }
            }
            PlannedOp::Rename { old_uri, new_uri } => {
                if let (Ok(from), Ok(to)) = (uri_to_path(old_uri), uri_to_path(new_uri)) {
                    snap.renames.push((crate::canon(&from), crate::canon(&to)));
                }
            }
        }
    }
    snap
}

/// Undoes a successfully applied plan from `snapshot` +
/// `report` (the same inverse machinery `apply_plan_locked`
/// uses for mid-apply failures), best-effort per action:
/// renames back, created files removed, closed originals
/// rewritten, open mirrors inverse-edited (clean state
/// restored when the doc was clean before the plan).
pub(crate) fn rollback_plan_locked(
    state: &mut AppState,
    snapshot: &PlanSnapshot,
    report: &RenameReport,
    origin: EditOrigin,
) {
    for (from, to) in snapshot.renames.iter().rev() {
        let _ = state.fs.rename(to, from);
    }
    for path in snapshot.creates.iter().rev() {
        let _ = state.fs.remove(path, false);
    }
    for (path, original) in &snapshot.closed_originals {
        let _ = state
            .fs
            .write_atomic(path, original, scode_workspace::WriteOptions::default());
    }
    for (doc, edits) in &report.open_edits {
        let Some((_, pre_text, was_dirty)) = snapshot.open_pre.iter().find(|(h, _, _)| h == doc)
        else {
            continue;
        };
        if let Ok(inverse) = inverse_edits(pre_text, edits)
            && apply_edits_locked(state, *doc, &inverse, origin).is_ok()
            && !was_dirty
            && let Some(entry) = state.docs.get_mut(doc)
        {
            let rev = entry.doc.revision();
            entry.doc.mark_saved(rev);
        }
    }
}

pub(crate) async fn wait_ready(
    client: &Client,
    recipes: &scode_lsp::router::Recipes,
    lang: &str,
    timeout: Duration,
    cancel: &CancelSignal,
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
        // W18-L1: observe cancel/revoke (revoke sets the same
        // flags via `cancel_for_docs`) while waiting, instead
        // of only after readiness — pre-fix a cancel during
        // slow init waited out the full readiness/timeout.
        if cancel.is_set() {
            return Err(ScodeError::cancelled());
        }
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

pub(crate) async fn cancel_wait(flag: Arc<CancelSignal>) {
    flag.wait().await;
}

struct Registration<T> {
    pending: PendingRequest<T>,
    tx: mpsc::Sender<ScodeResult<T>>,
    flag: Arc<CancelSignal>,
}

impl App {
    fn register<T>(&self, doc: DocHandle, rev: Revision) -> Registration<T> {
        let id = {
            let mut state = self.state.lock();
            let id = RequestId::new(state.next_request);
            state.next_request = state.next_request.saturating_add(1);
            id
        };
        let flag = Arc::new(CancelSignal::new());
        self.hub.register_cancel(id, doc, flag.clone());
        let (tx, rx) = mpsc::channel();
        Registration {
            pending: PendingRequest::with_hub(id, doc, rev, rx, Some(self.hub.clone())),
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
        let registry = state.registry.clone();
        let entry = doc_locked(&mut state, doc)?;
        if entry.syntax.is_none() {
            return Ok(TokenBatch {
                tokens: Vec::new(),
                complete: true,
                next_from: range.end,
            });
        }
        ensure_syntax(entry, &registry)?;
        let syntax = entry
            .syntax
            .as_ref()
            .ok_or_else(|| not_found("syntax document"))?;
        Ok(syntax.highlight(range, budget))
    }

    /// Fold ranges for a document (empty for plain text),
    /// computed once per revision and cached until the mirror
    /// revision moves (edit, resync, reload, or revert).
    pub fn folds(&self, doc: DocHandle) -> ScodeResult<Vec<ByteRange>> {
        let mut state = self.state.lock();
        let registry = state.registry.clone();
        let entry = doc_locked(&mut state, doc)?;
        if entry.syntax.is_none() {
            return Ok(Vec::new());
        }
        ensure_syntax(entry, &registry)?;
        let rev = entry.doc.revision();
        if let Some((cached_rev, ranges)) = &entry.folds_cache
            && *cached_rev == rev
        {
            return Ok((**ranges).clone());
        }
        let computed = entry
            .syntax
            .as_ref()
            .ok_or_else(|| not_found("syntax document"))?
            .folds()?;
        entry.folds_cache = Some((rev, Arc::new(computed.clone())));
        Ok(computed)
    }

    /// Whole fold ranges intersecting `range`, taken from the
    /// same per-revision cache as `folds` (empty for plain
    /// text or an empty range).
    pub fn folds_in(&self, doc: DocHandle, range: ByteRange) -> ScodeResult<Vec<ByteRange>> {
        if range.start >= range.end {
            return Ok(Vec::new());
        }
        let full = self.folds(doc)?;
        Ok(full
            .into_iter()
            .filter(|r| r.start < range.end && range.start < r.end)
            .collect())
    }

    /// Matching bracket pair at a byte offset, if any.
    pub fn bracket_at(
        &self,
        doc: DocHandle,
        offset: u32,
    ) -> ScodeResult<Option<(ByteRange, ByteRange)>> {
        let mut state = self.state.lock();
        let registry = state.registry.clone();
        let entry = doc_locked(&mut state, doc)?;
        if entry.syntax.is_none() {
            return Ok(None);
        }
        ensure_syntax(entry, &registry)?;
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
        let mut state = self.state.lock();
        crate::shared::drain_shared_doc_locked(&mut state, doc);
        let Some(entry) = state.docs.get(&doc) else {
            return false;
        };
        // W16-H1: no client use (or cached truth) once the
        // project is no longer live-trusted.
        match state.live_client(entry.project) {
            Some(client) => {
                client.has_diagnostics(&scode_lsp::features::path_to_file_uri(&entry.path))
            }
            None => false,
        }
    }

    /// Latest diagnostics for a document (empty when none/LSP
    /// off). W15 L4: reads the live client store directly
    /// (like `has_diagnostics`), so results are visible
    /// without waiting for a `poll_events` refresh; the
    /// poll-refreshed cache is only the fallback when no
    /// client exists.
    #[must_use]
    pub fn diagnostics(&self, doc: DocHandle) -> Vec<DiagnosticOut> {
        let mut state = self.state.lock();
        crate::shared::drain_shared_doc_locked(&mut state, doc);
        let Some(entry) = state.docs.get(&doc) else {
            return Vec::new();
        };
        if !state.projects.contains_key(&entry.project) {
            return Vec::new();
        }
        if let Some(client) = state.live_client(entry.project) {
            return client.diagnostics(&scode_lsp::features::path_to_file_uri(&entry.path));
        }
        if !state.project_live_trusted(entry.project) {
            // W16-H1: revoked projects report no diagnostics.
            return Vec::new();
        }
        entry.last_diagnostics.clone()
    }

    pub(crate) fn lsp_for(
        &self,
        doc: DocHandle,
    ) -> ScodeResult<(
        Arc<Client>,
        scode_proto::DocId,
        String,
        Revision,
        scode_lsp::router::Recipes,
    )> {
        let mut state = self.state.lock();
        crate::shared::drain_shared_doc_locked(&mut state, doc);
        let entry = state.docs.get(&doc).ok_or_else(|| not_found("document"))?;
        if entry.is_detached() {
            return Err(ScodeError::new(
                ErrorCode::Unsupported,
                "document has no file; language features need a saved path",
            ));
        }
        let proj = state
            .projects
            .get(&entry.project)
            .ok_or_else(|| not_found("project"))?;
        // W15 H1 + W16-H1: live trust gate — a revoked project
        // must never issue features even if a client handle
        // somehow survives, and a nested project whose parent
        // grant was revoked is untrusted by the store itself.
        let live_trusted = state.trust.is_trusted(&proj.root);
        if !live_trusted {
            return Err(ScodeError::new(
                ErrorCode::Permission,
                "LSP disabled (untrusted project)",
            ));
        }
        let client = proj.client.clone().ok_or_else(|| {
            if live_trusted {
                ScodeError::new(ErrorCode::Unsupported, "no LSP client configured")
            } else {
                ScodeError::new(ErrorCode::Permission, "LSP disabled (untrusted project)")
            }
        })?;
        if entry.large_file_mode == crate::types::LargeFileMode::ReadOnly
            || (entry.large_file_mode == crate::types::LargeFileMode::Large
                && !entry.large_file_features)
        {
            return Err(ScodeError::new(
                ErrorCode::Unsupported,
                "LSP disabled for large file",
            ));
        }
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
            entry.doc.revision(),
            proj.recipes.clone(),
        ))
    }

    /// Completion at a UTF-16 position (async; see PendingRequest).
    pub fn completion(
        &self,
        doc: DocHandle,
        pos: LineCol,
    ) -> ScodeResult<PendingRequest<CompletionOut>> {
        let (client, doc_id, lang, rev, recipes) = self.lsp_for(doc)?;
        let timeout = self.state.lock().request_timeout;
        let reg: Registration<CompletionOut> = self.register(doc, rev);
        let pending = reg.pending;
        let (tx, flag) = (reg.tx.clone(), reg.flag.clone());
        let req_id = pending.id();
        let hub = self.hub.clone();
        let state_arc = self.state.clone();
        self.runtime().spawn(async move {
            let mut result: ScodeResult<CompletionOut> = async {
                wait_ready(&client, &recipes, &lang, timeout, &flag).await?;
                let fut = client.completion(doc_id, pos);
                tokio::select! {
                    biased;
                    _ = cancel_wait(flag) => Err(ScodeError::cancelled()),
                    v = fut => v,
                }
            }
            .await;
            // W20-L1: ONE flag read, after the rev check,
            // used for both the Ok->Cancelled conversion
            // and the push stamp. Pre-fix the flag was read
            // before the state lock and re-read after it as
            // the stamp: revoke_trust sets the flag only
            // after releasing that lock, so a task parked on
            // it read false pre-lock and true as the stamp --
            // wait() delivered Ok while poll stale-dropped.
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
                Ok(v) => CompletedResult::Completion {
                    items: v.items.clone(),
                    is_incomplete: v.is_incomplete,
                },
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
        self.runtime().spawn(async move {
            let mut result: ScodeResult<Option<HoverOut>> = async {
                wait_ready(&client, &recipes, &lang, timeout, &flag).await?;
                let fut = client.hover(doc_id, pos);
                tokio::select! {
                    biased;
                    _ = cancel_wait(flag) => Err(ScodeError::cancelled()),
                    v = fut => v,
                }
            }
            .await;
            // W20-L1: ONE flag read, after the rev check,
            // used for both the Ok->Cancelled conversion
            // and the push stamp. Pre-fix the flag was read
            // before the state lock and re-read after it as
            // the stamp: revoke_trust sets the flag only
            // after releasing that lock, so a task parked on
            // it read false pre-lock and true as the stamp --
            // wait() delivered Ok while poll stale-dropped.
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
                Ok(v) => CompletedResult::Hover(v.clone()),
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
        self.runtime().spawn(async move {
            let mut result: ScodeResult<Vec<LocationOut>> = async {
                wait_ready(&client, &recipes, &lang, timeout, &flag).await?;
                let fut = client.definition(doc_id, pos);
                tokio::select! {
                    biased;
                    _ = cancel_wait(flag) => Err(ScodeError::cancelled()),
                    v = fut => v,
                }
            }
            .await;
            // W20-L1: ONE flag read, after the rev check,
            // used for both the Ok->Cancelled conversion
            // and the push stamp. Pre-fix the flag was read
            // before the state lock and re-read after it as
            // the stamp: revoke_trust sets the flag only
            // after releasing that lock, so a task parked on
            // it read false pre-lock and true as the stamp --
            // wait() delivered Ok while poll stale-dropped.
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
                Ok(v) => CompletedResult::Definition(v.clone()),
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
        self.runtime().spawn(async move {
            let mut result: ScodeResult<Vec<LocationOut>> = async {
                wait_ready(&client, &recipes, &lang, timeout, &flag).await?;
                let fut = client.references(doc_id, pos);
                tokio::select! {
                    biased;
                    _ = cancel_wait(flag) => Err(ScodeError::cancelled()),
                    v = fut => v,
                }
            }
            .await;
            // W20-L1: ONE flag read, after the rev check,
            // used for both the Ok->Cancelled conversion
            // and the push stamp. Pre-fix the flag was read
            // before the state lock and re-read after it as
            // the stamp: revoke_trust sets the flag only
            // after releasing that lock, so a task parked on
            // it read false pre-lock and true as the stamp --
            // wait() delivered Ok while poll stale-dropped.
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
                Ok(v) => CompletedResult::References(v.clone()),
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
        self.runtime().spawn(async move {
            // W16-M1/L1 phase tracking: `in_apply` once the
            // pre-apply cancel/rev checks have passed (errors from
            // here surface at the current rev); `applied` once the
            // mutation actually landed (late cancel must not
            // convert Ok to Cancelled over a mutated mirror).
            let mut applied = false;
            let mut in_apply = false;
            let mut result: ScodeResult<RenameReport> = async {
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
                // W15 L10: app-level rev recheck under the
                // lock before applying anything (backstop to
                // the scode-lsp Pending rev guard).
                let project = {
                    let entry = state.docs.get(&doc).ok_or_else(|| not_found("document"))?;
                    if entry.doc.revision() != rev {
                        return Err(ScodeError::cancelled());
                    }
                    entry.project
                };
                in_apply = true;
                let applied_result =
                    apply_plan_locked(&mut state, project, &plan, EditOrigin::Rename);
                if applied_result.is_ok() {
                    applied = true;
                }
                applied_result
            }
            .await;
            // W15 M2: a non-cancellation error (e.g. an apply
            // failure after rollback) must surface as
            // Completed(Error), not be masked as StaleDropped
            // by poll's rev check. Pinning effective_rev to
            // the current rev for such errors delivers it;
            // cancelled/stale errors keep the issue rev and
            // stale-drop as before.
            // W16-L1: only APPLY-phase errors (post-check,
            // post-rollback) pin to the current rev; server-phase
            // errors keep the issue rev and stale-drop after an
            // in-flight edit, per the CompletedResult contract.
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
            // W20-L1: single flag read after the rev check
            // (see the non-mutating tasks); the applied arm
            // forgets the flag and stamps false directly.
            let cancelled_stamp = if result.is_ok() && applied {
                // W16-M1: cancel/revoke only gates PRE-apply. The
                // mutation has landed (mirror and, for rename,
                // closed files on disk), so deliver Ok and forget
                // the cancel flag so poll surfaces Completed
                // instead of StaleDropped. Converting to
                // Err(Cancelled) here left mirror/Editor diverged.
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
                Ok(v) => CompletedResult::Rename(v.clone()),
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

    /// Formats a document (async): applies the server edits to
    /// the mirror and returns them for the Editor.
    pub fn format_document(&self, doc: DocHandle) -> ScodeResult<PendingRequest<Vec<TextEdit>>> {
        let (client, doc_id, lang, rev, recipes) = self.lsp_for(doc)?;
        let settings = self.state.lock().settings.clone();
        let (tab_size, insert_spaces) = (settings.tab_size, settings.insert_spaces);
        let timeout = self.state.lock().request_timeout;
        let reg: Registration<Vec<TextEdit>> = self.register(doc, rev);
        let pending = reg.pending;
        let (tx, flag) = (reg.tx.clone(), reg.flag.clone());
        let req_id = pending.id();
        let hub = self.hub.clone();
        let state_arc = self.state.clone();
        self.runtime().spawn(async move {
            // W16-M1/L1 phase tracking (see rename_symbol).
            let mut applied = false;
            let mut in_apply = false;
            let mut result: ScodeResult<Vec<TextEdit>> = async {
                wait_ready(&client, &recipes, &lang, timeout, &flag).await?;
                let fut = client.formatting_with_options(doc_id, tab_size, insert_spaces);
                let incoming: Vec<IncomingTextEdit> = tokio::select! {
                    biased;
                    _ = cancel_wait(flag.clone()) => return Err(ScodeError::cancelled()),
                    v = fut => v?,
                };
                if flag.is_set() {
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
                    // W15 L10: app-level rev recheck under the
                    // lock before applying (the scode-lsp
                    // Pending guard backstops, but the app must
                    // not apply edits computed for a stale rev).
                    if entry.doc.revision() != rev {
                        return Err(ScodeError::cancelled());
                    }
                    in_apply = true;
                    for (range, new_text) in &pairs {
                        edits.push(TextEdit {
                            start_utf16: entry.doc.line_col_to_utf16(range.start)?,
                            end_utf16: entry.doc.line_col_to_utf16(range.end)?,
                            new_text: new_text.clone().into(),
                        });
                    }
                }
                let applied_result =
                    apply_edits_locked(&mut state, doc, &edits, EditOrigin::Format);
                match applied_result {
                    Ok(_applied)
                        if state
                            .docs
                            .get(&doc)
                            .is_some_and(|entry| entry.doc.is_shared()) =>
                    {
                        applied = true;
                        Ok(Vec::new())
                    }
                    Ok(applied_edits) => {
                        applied = true;
                        Ok(applied_edits)
                    }
                    Err(e) => Err(e),
                }
            }
            .await;
            // W15 M2: a non-cancellation error (e.g. an apply
            // failure after rollback) must surface as
            // Completed(Error), not be masked as StaleDropped
            // by poll's rev check. Pinning effective_rev to
            // the current rev for such errors delivers it;
            // cancelled/stale errors keep the issue rev and
            // stale-drop as before.
            // W16-L1: only APPLY-phase errors (post-check,
            // post-rollback) pin to the current rev; server-phase
            // errors keep the issue rev and stale-drop after an
            // in-flight edit, per the CompletedResult contract.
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
            // W20-L1: single flag read after the rev check
            // (see the non-mutating tasks); the applied arm
            // forgets the flag and stamps false directly.
            let cancelled_stamp = if result.is_ok() && applied {
                // W16-M1: cancel/revoke only gates PRE-apply. The
                // mutation has landed (mirror and, for rename,
                // closed files on disk), so deliver Ok and forget
                // the cancel flag so poll surfaces Completed
                // instead of StaleDropped. Converting to
                // Err(Cancelled) here left mirror/Editor diverged.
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
                Ok(v) => CompletedResult::Format(v.clone()),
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

    /// Code actions for a range (async). The offered actions are
    /// remembered per document for `apply_code_action`.
    pub fn code_actions(
        &self,
        doc: DocHandle,
        range: LineColRange,
    ) -> ScodeResult<PendingRequest<Vec<CodeActionOut>>> {
        let (client, doc_id, lang, rev, recipes) = self.lsp_for(doc)?;
        // W24-M1: the doc path this offer is issued for.
        // The store below is gated on it still matching,
        // and apply verifies plan Edit URIs against it, so
        // a rename landing while the request is in flight
        // (revision unchanged) cannot resurrect an
        // old-path plan.
        let issue_path = {
            let state = self.state.lock();
            state.docs.get(&doc).map(|e| e.path.clone())
        };
        let timeout = self.state.lock().request_timeout;
        let reg: Registration<Vec<CodeActionOut>> = self.register(doc, rev);
        let pending = reg.pending;
        let (tx, flag) = (reg.tx.clone(), reg.flag.clone());
        let req_id = pending.id();
        let hub = self.hub.clone();
        let state_arc = self.state.clone();
        self.runtime().spawn(async move {
            let mut result: ScodeResult<Vec<CodeActionOut>> = async {
                wait_ready(&client, &recipes, &lang, timeout, &flag).await?;
                let fut = client.code_action(doc_id, range, range.start);
                let actions = tokio::select! {
                    biased;
                    _ = cancel_wait(flag.clone()) => return Err(ScodeError::cancelled()),
                    v = fut => v?,
                };
                if flag.is_set() {
                    return Err(ScodeError::cancelled());
                }
                // W22-L3: do NOT store the offer here. The flag
                // check above is pre-lock; a revocation landing
                // while parked on the store lock clears offers
                // and then sets the flag, so an unconditional
                // store resurrects on re-trust. The store moves
                // into the stamp lock hold below, gated on the
                // same reads that decide the result.
                Ok(actions)
            }
            .await;
            // W20-L1: ONE flag read, after the rev check,
            // used for both the Ok->Cancelled conversion
            // and the push stamp. Pre-fix the flag was read
            // before the state lock and re-read after it as
            // the stamp: revoke_trust sets the flag only
            // after releasing that lock, so a task parked on
            // it read false pre-lock and true as the stamp --
            // wait() delivered Ok while poll stale-dropped.
            let cancelled_stamp = if result.is_ok() {
                // W22-L3: one lock hold decides rev freshness,
                // live trust, the (single, post-rev-check) cancel
                // read and the offer store. Revoke clears offers
                // under this same lock, so store-vs-revoke are
                // serialized: if revoke ran first, live trust is
                // false (or the flag is set) and nothing is
                // stored; if we store first, revoke's clear
                // removes it. A cancelled/stale/revoked
                // completion therefore never leaves a stored
                // offer behind to resurrect after re-trust.
                let mut state = state_arc.lock();
                let (rev_fresh, live_trusted, path_fresh) = {
                    let entry = state.docs.get(&doc);
                    (
                        entry.map(|e| e.doc.revision()) == Some(rev),
                        entry.is_some_and(|e| state.project_live_trusted(e.project)),
                        entry.is_some_and(|e| issue_path.as_ref() == Some(&e.path)),
                    )
                };
                let cancelled_now = hub.is_cancelled(req_id);
                if cancelled_now || !live_trusted || !rev_fresh || !path_fresh {
                    result = Err(ScodeError::cancelled());
                } else if let Ok(actions) = &result
                    && let Some(entry) = state.docs.get_mut(&doc)
                {
                    entry.last_code_actions = actions.clone();
                    entry.last_code_actions_rev = Some(rev);
                    entry.last_code_actions_consumed = vec![false; actions.len()];
                    entry.last_code_actions_path = issue_path.clone();
                }
                // W26-L1: path freshness joins the stamp. A rename
                // does not bump rev, so without it a path-stale
                // completion (converted to Err(Cancelled) above)
                // passed poll's rev check and surfaced as
                // Completed(Error(Cancelled)) instead of
                // StaleDropped, disagreeing with wait().
                cancelled_now || !live_trusted || !path_fresh
            } else {
                hub.is_cancelled(req_id)
            };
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
                cancelled: cancelled_stamp,
                applied: false,
                result: completed,
            });
        });
        Ok(pending)
    }

    /// Applies a previously offered code action by index (W14
    /// task 1, PRD 060 section 6).
    ///
    /// An edit-bearing action is applied atomically through the
    /// same plan path as rename (`apply_plan_locked`, which applies
    /// open documents via `apply_edits` and returns their Editor
    /// edits); the returned `Edits` are the target document's.
    /// Edits to other open documents in the same plan are applied
    /// to their mirrors — the bridge for those documents sees them
    /// via `document_text` / the next echo reconcile. A
    /// command-only action touches no text and returns
    /// `ApplyCodeAction::Command` so the bridge dispatches it (no
    /// shell). An out-of-range index is `E_PARSE`.
    ///
    /// W18-M1 gates (checked under the same lock hold as the
    /// apply): revoked/untrusted projects get `E_PERMISSION`
    /// for every action kind, and a menu offered at an older
    /// revision than the document's current one is refused
    /// with `E_CONFLICT` — stored plans never apply over
    /// revocation or in-flight user edits. W20-L3: a
    /// successfully applied index is consumed (one-shot);
    /// replaying it is `E_CONFLICT` even though siblings
    /// from the same offer stay applicable via the restamp.
    ///
    /// W24-M1: stored offers are cleared on every re-path
    /// (watcher and api rename), and an edit-bearing plan
    /// whose Edit URI still names the offered path after
    /// the doc moved is refused `E_CONFLICT` here, so a
    /// stale plan can never edit the old location.
    pub fn apply_code_action(
        &self,
        doc: DocHandle,
        index: usize,
    ) -> ScodeResult<crate::types::ApplyCodeAction> {
        // W18-M1: gate + apply under ONE lock hold. Pre-fix this
        // read the stored action unlocked, so a revocation (its
        // clients already torn down) or an in-flight user edit
        // between the read and `apply_plan_locked` still applied
        // the stale plan — mock plans carry `version: None`, so
        // the plan's own version check could not catch it.
        // Order: live trust (Permission) -> index (Parse) ->
        // issue-rev stamp (Conflict when the doc moved).
        let mut state = self.state.lock();
        crate::shared::drain_shared_doc_locked(&mut state, doc);
        let (action, project, offered_rev, current_rev, consumed, current_path, offered_path) = {
            let entry = state.docs.get(&doc).ok_or_else(|| not_found("document"))?;
            if !state.project_live_trusted(entry.project) {
                return Err(ScodeError::new(
                    ErrorCode::Permission,
                    "LSP disabled (untrusted project)",
                ));
            }
            let action = entry.last_code_actions.get(index).cloned().ok_or_else(|| {
                ScodeError::invalid_range(format!(
                    "code action index {index} out of range ({} offered)",
                    entry.last_code_actions.len()
                ))
            })?;
            let consumed = entry
                .last_code_actions_consumed
                .get(index)
                .copied()
                .unwrap_or(false);
            (
                action,
                entry.project,
                entry.last_code_actions_rev,
                entry.doc.revision(),
                consumed,
                entry.path.clone(),
                entry.last_code_actions_path.clone(),
            )
        };
        // W20-L3: a successfully applied index is consumed
        // (one-shot menu), even though the restamp below
        // keeps sibling actions from the same offer
        // applicable at the new rev.
        if consumed {
            return Err(ScodeError::conflict(format!(
                "code action {index} already applied; re-request code actions"
            )));
        }
        if offered_rev != Some(current_rev) {
            return Err(ScodeError::conflict(format!(
                "code actions stale: offered at rev {offered_rev:?}, document is at {current_rev:?}"
            )));
        }
        // W24-M1 URI guard (defence in depth behind the
        // repath clears in poll.rs repath_doc and project.rs
        // rename_file): a stored plan whose Edit (or
        // Delete / Rename-from) URI still names the offered
        // path while the doc has moved must refuse
        // E_CONFLICT here, never fall through to the
        // closed-file path at the old location (the
        // sentinel wrong-file write). Legitimate edits to
        // other files (URIs other than the offered self
        // path) are untouched.
        if let Some(plan) = &action.edit
            && let Some(root) = state.projects.get(&project).map(|p| p.root.clone())
        {
            for op in plan.ops() {
                let uri: Option<&str> = match op {
                    PlannedOp::Edit { uri, .. } => Some(uri.as_ref()),
                    PlannedOp::Delete { uri } => Some(uri.as_ref()),
                    PlannedOp::Rename { old_uri, .. } => Some(old_uri.as_ref()),
                    PlannedOp::Create { .. } => None,
                };
                if let Some(uri) = uri
                    && let Ok(raw) = uri_to_path(uri)
                    && let Ok(edit_path) = crate::resolve_inside(&root, &raw)
                    && offered_path.as_ref() == Some(&edit_path)
                    && edit_path != current_path
                {
                    return Err(ScodeError::conflict(format!(
                        "code action plan edits {} but document is now at {}; re-request code actions at the current path",
                        edit_path.display(),
                        current_path.display()
                    )));
                }
            }
        }
        let shared_doc = state
            .docs
            .get(&doc)
            .is_some_and(|entry| entry.doc.is_shared());
        let target_edits = |report: &RenameReport| -> Vec<TextEdit> {
            if shared_doc {
                return Vec::new();
            }
            report
                .open_edits
                .iter()
                .find(|(h, _)| *h == doc)
                .map(|(_, e)| e.clone())
                .unwrap_or_default()
        };
        // A successful apply re-stamps the menu at the new rev
        // (our own edits moved it), so sibling actions from the
        // same offer stay applicable; user edits do not
        // re-stamp and remain refused above. W20-L3: the
        // applied index is additionally consumed so the
        // restamp cannot make it replayable.
        let restamp = |state: &mut AppState| {
            if let Some(entry) = state.docs.get_mut(&doc) {
                entry.last_code_actions_rev = Some(entry.doc.revision());
                entry.last_code_actions_path = Some(entry.path.clone());
                if let Some(slot) = entry.last_code_actions_consumed.get_mut(index) {
                    *slot = true;
                }
            }
        };
        match (action.edit, action.command) {
            (Some(plan), Some(command)) => {
                let report = apply_plan_locked(&mut state, project, &plan, EditOrigin::Lsp)?;
                let edits = target_edits(&report);
                restamp(&mut state);
                Ok(crate::types::ApplyCodeAction::EditAndCommand { edits, command })
            }
            (Some(plan), None) => {
                let report = apply_plan_locked(&mut state, project, &plan, EditOrigin::Lsp)?;
                let edits = target_edits(&report);
                restamp(&mut state);
                Ok(crate::types::ApplyCodeAction::Edits(edits))
            }
            (None, Some(command)) => {
                restamp(&mut state);
                Ok(crate::types::ApplyCodeAction::Command(command))
            }
            (None, None) => {
                restamp(&mut state);
                Ok(crate::types::ApplyCodeAction::Edits(Vec::new()))
            }
        }
    }

    /// Cancels a pending request by app request id. Returns
    /// `true` when the request is (still) registered; its
    /// completion surfaces as `StaleDropped`, never `Completed`.
    #[must_use]
    pub fn cancel(&self, req: RequestId) -> bool {
        match self.hub.flag(req) {
            Some(flag) => {
                flag.set();
                true
            }
            None => false,
        }
    }

    /// Stderr ring-buffer lines for one configured server.
    pub fn lsp_stderr(
        &self,
        p: crate::types::ProjectHandle,
        server_id: &str,
    ) -> ScodeResult<Vec<String>> {
        let state = self.state.lock();
        let proj = state.projects.get(&p).ok_or_else(|| not_found("project"))?;
        if !state.trust.is_trusted(&proj.root) {
            return Err(ScodeError::new(
                ErrorCode::Permission,
                "LSP disabled (untrusted project)",
            ));
        }
        Ok(proj
            .client
            .as_ref()
            .map(|c| c.server_stderr(server_id))
            .unwrap_or_default())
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
            Some(proj) => {
                if !state.trust.is_trusted(&proj.root) {
                    // W16-H1: live trust, not the cached flag.
                    vec![scode_lsp::client::Client::restricted_status()]
                } else {
                    match &proj.client {
                        Some(c) => c.status(),
                        None => Vec::new(),
                    }
                }
            }
            None => Vec::new(),
        }
    }
}
#[cfg(test)]
mod w14_tests {
    use super::*;
    use crate::types::TrustDecision;
    use std::path::PathBuf;

    /// W14 task 3 regression (red on pre-fix code): `document_edited`
    /// must record pending tree-sitter edits via `edited()` (O(edit),
    /// record-only) instead of leaving the syntax tree untouched so
    /// the next highlight pays a full reparse.
    #[test]
    fn w14_document_edited_records_syntax_pending_edit() {
        let base = std::env::var_os("TMPDIR")
            .map(PathBuf::from)
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or_else(|| {
                std::env::var_os("HOME")
                    .map(|h| PathBuf::from(h).join("cache/tmp"))
                    .unwrap_or_else(|| PathBuf::from("target/w14-unit-tests"))
            });
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        let dir = base.join(format!("w14-unit-{}-{stamp}", std::process::id()));
        let root = dir.join("proj");
        let storage = dir.join("storage");
        std::fs::create_dir_all(&root).expect("root");
        std::fs::create_dir_all(&storage).expect("storage");
        let path = root.join("main.rs");
        std::fs::write(&path, "fn main() { let x = 1; }\n").expect("fixture");
        let app = crate::App::new(crate::AppConfig::with_storage_root(storage)).expect("app");
        let project = app
            .open_project(&root, TrustDecision::Untrusted)
            .expect("open untrusted");
        let doc = app.open_document(project, &path).expect("open doc");
        app.document_edited(doc, "fn main() { let x = 2; }\n")
            .expect("edit")
            .expect("delta");
        let pending = {
            let state = app.state.lock();
            let entry = state.docs.get(&doc).expect("entry");
            entry
                .syntax
                .as_ref()
                .expect("syntax doc")
                .pending_edit_count()
        };
        assert!(
            pending >= 1,
            "W14 regression: document_edited recorded no syntax pending edits (pre-fix pending=0; next highlight full-reparses)"
        );
        // The next highlight reparses once (incremental) and clears.
        let batch = app
            .highlight(
                doc,
                ByteRange {
                    start: 0,
                    end: u32::try_from("fn main() { let x = 2; }\n".len()).expect("len"),
                },
                Duration::from_secs(2),
            )
            .expect("highlight");
        assert!(!batch.tokens.is_empty(), "highlight after edit empty");
        let pending_after = {
            let state = app.state.lock();
            state
                .docs
                .get(&doc)
                .expect("entry2")
                .syntax
                .as_ref()
                .expect("syntax2")
                .pending_edit_count()
        };
        assert_eq!(pending_after, 0, "reparse must consume pending edits");
        drop(app);
        let _ = std::fs::remove_dir_all(&dir);
    }
}

#[cfg(test)]
mod w30_tests {
    use super::*;
    use crate::types::TrustDecision;
    use std::path::PathBuf;

    #[test]
    fn w30_error_edit_highlight_does_not_reopen_syntax() {
        let base = std::env::var_os("TMPDIR")
            .map(PathBuf::from)
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or_else(|| {
                std::env::var_os("HOME")
                    .map(|h| PathBuf::from(h).join("cache/tmp"))
                    .unwrap_or_else(|| PathBuf::from("target/w30-unit-tests"))
            });
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        let dir = base.join(format!("w30-unit-{}-{stamp}", std::process::id()));
        let root = dir.join("proj");
        let storage = dir.join("storage");
        std::fs::create_dir_all(&root).expect("root");
        std::fs::create_dir_all(&storage).expect("storage");
        let mut text = String::new();
        for i in 0..3 {
            text.push_str(&format!(
                "fn function_{i:04}() -> i32 {{\n    let value_{i} = {i};\n    let text = \"generated bench source {i}\";\n    // comment {i}\n    value_{i}\n}}\n"
            ));
        }
        assert_eq!(text.len(), 369, "fixture is three bench-template functions");
        let path = root.join("main.rs");
        std::fs::write(&path, &text).expect("fixture");
        let app = crate::App::new(crate::AppConfig::with_storage_root(storage)).expect("app");
        let project = app
            .open_project(&root, TrustDecision::Untrusted)
            .expect("open untrusted");
        let doc = app.open_document(project, &path).expect("open doc");
        let mut model = text.clone();
        model.insert_str(109, "/*");
        app.document_edited(doc, &model)
            .expect("edit")
            .expect("delta");
        let batch = app
            .highlight(
                doc,
                ByteRange {
                    start: 0,
                    end: u32::try_from(model.len()).expect("len"),
                },
                Duration::from_secs(2),
            )
            .expect("highlight");
        assert!(batch.complete, "highlight after error edit must complete");
        let (parse_count, has_error, nodes, lang_id) = {
            let state = app.state.lock();
            let entry = state.docs.get(&doc).expect("entry");
            let syntax = entry.syntax.as_ref().expect("syntax doc");
            (
                syntax.parse_count(),
                syntax.has_error(),
                syntax.syntax_nodes(),
                entry.syntax_language_id.expect("lang id"),
            )
        };
        assert!(has_error, "error edit must land on an error tree");
        let registry = app.state.lock().registry.clone();
        let oracle = scode_syntax::Document::open(&registry, lang_id, &model).expect("oracle open");
        assert!(
            oracle.sexp().contains("ERROR"),
            "fixture must land on an error tree, got {}",
            oracle.sexp()
        );
        let len = model.len() as u32;
        for node in &nodes {
            assert!(
                node.range.start <= node.range.end && node.range.end <= len,
                "node range outside text: {node:?}"
            );
        }
        let oracle_batch = oracle.highlight(
            ByteRange {
                start: 0,
                end: u32::try_from(model.len()).expect("len"),
            },
            Duration::from_secs(2),
        );
        assert_eq!(batch.tokens, oracle_batch.tokens, "tokens must equal fresh");
        assert_eq!(
            parse_count, 2,
            "w30_o1 error-edit highlight must not reopen (reparse increments to 2; reopen resets to 1)"
        );
        drop(app);
        let _ = std::fs::remove_dir_all(&dir);
    }
}

#[cfg(test)]
mod w34_tests {
    use super::*;
    use crate::types::TrustDecision;
    use std::path::PathBuf;

    #[test]
    fn w34_highlight_after_one_char_edit_requests_viewport_only() {
        let base = std::env::var_os("TMPDIR")
            .map(PathBuf::from)
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or_else(|| {
                std::env::var_os("HOME")
                    .map(|h| PathBuf::from(h).join("cache/tmp"))
                    .unwrap_or_else(|| PathBuf::from("target/w34-unit-tests"))
            });
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        let dir = base.join(format!("w34-unit-{}-{stamp}", std::process::id()));
        let root = dir.join("proj");
        let storage = dir.join("storage");
        std::fs::create_dir_all(&root).expect("root");
        std::fs::create_dir_all(&storage).expect("storage");
        let mut text = String::new();
        for i in 0..1000 {
            text.push_str(&format!(
                "fn function_{i}() -> i32 {{ let value = {i}; value }}\n"
            ));
        }
        let edit_byte = text.find("value = 500").expect("edit pos");
        let mut model = text.clone();
        model.replace_range(edit_byte + 8..edit_byte + 9, "6");
        assert_eq!(
            model.len(),
            text.len(),
            "one-char substitution keeps length"
        );
        let path = root.join("main.rs");
        std::fs::write(&path, &text).expect("fixture");
        let app = crate::App::new(crate::AppConfig::with_storage_root(storage)).expect("app");
        let project = app
            .open_project(&root, TrustDecision::Untrusted)
            .expect("open untrusted");
        let doc = app.open_document(project, &path).expect("open doc");
        app.document_edited(doc, &model)
            .expect("edit")
            .expect("delta");
        let viewport_half = 500u32;
        let requested = ByteRange {
            start: (edit_byte as u32).saturating_sub(viewport_half),
            end: (edit_byte as u32) + viewport_half,
        };
        assert!(
            requested.end - requested.start <= 2 * viewport_half,
            "requested range {}..{} exceeds 2x viewport after a 1-char edit",
            requested.start,
            requested.end
        );
        let batch = app
            .highlight(doc, requested, Duration::from_secs(2))
            .expect("highlight");
        assert!(
            batch.complete,
            "viewport highlight after edit must complete"
        );
        assert_eq!(batch.next_from, requested.end);
        assert!(
            batch
                .tokens
                .iter()
                .all(|t| t.range.start >= requested.start && t.range.end <= requested.end),
            "highlight tokens must stay inside the requested viewport range"
        );
        let (parse_count, lang_id) = {
            let state = app.state.lock();
            let entry = state.docs.get(&doc).expect("entry");
            let syntax = entry.syntax.as_ref().expect("syntax doc");
            (
                syntax.parse_count(),
                entry.syntax_language_id.expect("lang id"),
            )
        };
        assert_eq!(
            parse_count, 2,
            "highlight after a 1-char edit must reparse incrementally once, not reopen"
        );
        let registry = app.state.lock().registry.clone();
        let oracle = scode_syntax::Document::open(&registry, lang_id, &model).expect("oracle open");
        let oracle_batch = oracle.highlight(requested, Duration::from_secs(2));
        assert_eq!(
            batch.tokens, oracle_batch.tokens,
            "viewport highlight after edit must equal fresh highlight"
        );
        drop(app);
        let _ = std::fs::remove_dir_all(&dir);
    }
}

#[cfg(test)]
mod w16_tests {
    use super::*;
    use crate::types::{AppEvent, CompletedResult, TrustDecision};
    use scode_lsp::mock_server::{mock_args, mock_exe, wait_for_record};
    use scode_lsp::router::{Recipe, Recipes};
    use std::path::PathBuf;
    use std::time::Instant;

    fn w16_fixture(script: &str) -> (crate::App, PathBuf, PathBuf, PathBuf) {
        let base = std::env::var_os("TMPDIR")
            .map(PathBuf::from)
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or_else(|| {
                std::env::var_os("HOME")
                    .map(|h| PathBuf::from(h).join("cache/tmp"))
                    .unwrap_or_else(|| PathBuf::from("target/w16-unit-tests"))
            });
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        let dir = base.join(format!("w16-unit-{}-{stamp}", std::process::id()));
        let root = dir.join("proj");
        let storage = dir.join("storage");
        std::fs::create_dir_all(&root).expect("root");
        std::fs::create_dir_all(&storage).expect("storage");
        std::fs::write(root.join("main.rs"), "fn main() {}\n").expect("fixture");
        let record = dir.join("record.txt");
        let mut recipe = Recipe::new("mock", &mock_exe().to_string_lossy(), &["rust"]);
        recipe.args = mock_args();
        recipe.env.insert("SCODE_MOCK_LSP".into(), script.into());
        recipe.env.insert(
            "SCODE_MOCK_RECORD".into(),
            record.to_string_lossy().into_owned().into_boxed_str(),
        );
        let mut recipes = Recipes::empty();
        recipes.upsert(recipe);
        let app =
            crate::App::new(crate::AppConfig::with_storage_root(storage).with_recipes(recipes))
                .expect("app");
        (app, dir, root, record)
    }

    fn wait_ready(app: &crate::App, doc: DocHandle) {
        let deadline = Instant::now() + Duration::from_secs(10);
        while app.diagnostics(doc).is_empty() {
            assert!(Instant::now() < deadline, "diagnostics never arrived");
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    /// W16-M1 (format): cancel landing while the format task is
    /// blocked on the state lock inside apply (its pre-apply
    /// flag check has already passed) must deliver Ok once
    /// applied, never Err(Cancelled) over a mutated mirror.
    /// Pre-fix converted Ok->Err(Cancelled) after applying.
    #[test]
    fn w16_m1_cancel_during_format_apply_delivers_ok() {
        let (app, dir, root, record) = w16_fixture("default");
        let project = app
            .open_project(&root, TrustDecision::Trusted)
            .expect("open");
        let doc = app
            .open_document(project, &root.join("main.rs"))
            .expect("doc");
        wait_ready(&app, doc);
        let mut gated = false;
        for _attempt in 0..20 {
            let pend = app.format_document(doc).expect("format issue");
            assert!(
                wait_for_record(&record, "method=formatting", Duration::from_secs(10)),
                "mock never saw formatting"
            );
            // Hold the state lock: the task (server reply already
            // sent) can only be at its apply lock acquisition.
            let guard = app.state.lock();
            std::thread::sleep(Duration::from_millis(500));
            if pend.try_result().is_some() {
                // Task applied before we took the lock (won the
                // race); retry with a fresh request.
                drop(guard);
                continue;
            }
            assert!(app.cancel(pend.id()), "cancel flag not registered");
            drop(guard);
            let res = pend.wait(Duration::from_secs(10)).expect("format result");
            let edits = res.expect(
                "W16 M1 regression: cancel during format apply converted the applied format to Err(Cancelled) (mirror mutated, Editor never receives edits)",
            );
            assert!(!edits.is_empty(), "format edits must be delivered");
            assert!(
                app.document_text(doc)
                    .expect("text")
                    .starts_with("formatted\n"),
                "format must be applied to the mirror"
            );
            // Poll must surface Completed(Format), not StaleDropped.
            let deadline = Instant::now() + Duration::from_secs(10);
            loop {
                let batch = app.poll_events(Duration::from_millis(50));
                let mut done = false;
                for ev in &batch {
                    if let AppEvent::Completed(c) = ev
                        && c.request == pend.id()
                    {
                        assert!(
                            matches!(c.result, CompletedResult::Format(_)),
                            "W16 M1 regression: expected Completed(Format), got {:?}",
                            c.result
                        );
                        done = true;
                    }
                    if let AppEvent::StaleDropped { request, .. } = ev
                        && *request == pend.id()
                    {
                        panic!("W16 M1 regression: applied format stale-dropped in poll");
                    }
                }
                if done {
                    break;
                }
                assert!(
                    Instant::now() < deadline,
                    "format completion never surfaced"
                );
            }
            gated = true;
            break;
        }
        assert!(gated, "never reached the gated apply window in 20 attempts");
        drop(app);
        let _ = std::fs::remove_dir_all(&dir);
    }
    /// W22-L3 regression (red on pre-fix code): a code-action
    /// offer whose request is cancelled by revocation while
    /// the task is parked on the state lock at the store must
    /// not be stored. Pre-fix the task checked the cancel flag
    /// before the lock, stored unconditionally after revoke
    /// had cleared offers, and the stamp then converted
    /// wait() to Err(Cancelled) -- but the stored offer
    /// resurrected on re-trust (apply_code_action(0) returned
    /// Ok and mutated the mirror). Holding the state lock
    /// here parks the task at the store exactly like the
    /// reviewer probe-ca race (revoke clears under the lock,
    /// then sets the flag; the parked task wakes after both).
    #[test]
    fn w22_l3_cancelled_offer_does_not_resurrect_after_retrust_regression() {
        let (app, dir, root, record) = w16_fixture("code_actions");
        let project = app
            .open_project(&root, TrustDecision::Trusted)
            .expect("open");
        let doc = app
            .open_document(project, &root.join("main.rs"))
            .expect("doc");
        wait_ready(&app, doc);
        let range = LineColRange {
            start: LineCol::new(0, 0),
            end: LineCol::new(0, 1),
        };
        let mut gated = false;
        for _attempt in 0..20 {
            let pend = app.code_actions(doc, range).expect("code_actions issue");
            assert!(
                wait_for_record(&record, "method=codeAction", Duration::from_secs(10)),
                "mock never saw codeAction"
            );
            // Hold the state lock: the task (server reply
            // already sent) can only be parked at the
            // offer-store lock acquisition, its pre-lock flag
            // check already passed.
            let mut guard = app.state.lock();
            std::thread::sleep(Duration::from_millis(500));
            if pend.try_result().is_some() {
                // Task stored+completed before we took the
                // lock (won the race); retry fresh.
                drop(guard);
                continue;
            }
            // Revoke's in-lock phase: trust revoked and stored
            // offers cleared; the cancel flag is set next (real
            // revoke_trust sets it after releasing the lock via
            // cancel_for_docs -- ordering vs the parked task is
            // the same).
            let proj_root = guard.projects.get(&project).expect("project").root.clone();
            guard.trust.revoke(&proj_root);
            if let Some(entry) = guard.docs.get_mut(&doc) {
                entry.clear_code_actions();
            }
            assert!(app.cancel(pend.id()), "cancel not registered");
            drop(guard);
            let res = pend.wait(Duration::from_secs(10)).expect("wait result");
            assert_eq!(
                res.unwrap_err().code,
                ErrorCode::Cancelled,
                "W22-L3 precondition: cancelled-by-revocation code_actions must deliver Err(Cancelled) via wait()"
            );
            app.trust(&root, false).expect("re-trust");
            let applied = app.apply_code_action(doc, 0);
            assert!(
                applied.is_err(),
                "W22-L3 regression: code-action offer cancelled by revocation resurrected after re-trust: apply_code_action(0) returned Ok({applied:?}) and mutated the mirror to {:?} (wait() was Err(Cancelled))",
                app.document_text(doc).expect("text")
            );
            assert_eq!(
                app.document_text(doc).expect("text after refused apply"),
                "fn main() {}\n",
                "W22-L3 regression: refused apply mutated the mirror"
            );
            gated = true;
            break;
        }
        assert!(gated, "never reached the gated store window in 20 attempts");
        drop(app);
        let _ = std::fs::remove_dir_all(&dir);
    }
    /// W24-M1 URI-guard regression (red on pre-fix code): if
    /// a re-path ever reaches the doc without clearing the
    /// stored offers (simulated here by moving the entry
    /// path directly, as a missed repath route or a
    /// store-after-repath race would), apply must refuse
    /// with E_CONFLICT because the plan Edit URI still
    /// names the offered path, not the doc current path.
    /// Pre-fix apply fell through to the closed-file path
    /// at the old location and mutated the sentinel.
    #[test]
    fn w24_m1_apply_refuses_stale_plan_uri_after_unrecorded_repath_regression() {
        let (app, dir, root, _record) = w16_fixture("code_actions");
        let project = app
            .open_project(&root, TrustDecision::Trusted)
            .expect("open");
        let doc = app
            .open_document(project, &root.join("main.rs"))
            .expect("doc");
        wait_ready(&app, doc);
        let range = LineColRange {
            start: LineCol::new(0, 0),
            end: LineCol::new(0, 1),
        };
        let pend = app.code_actions(doc, range).expect("code_actions issue");
        let res = pend.wait(Duration::from_secs(10)).expect("wait result");
        let actions = res.expect("code_actions ok");
        assert_eq!(actions.len(), 2, "{actions:?}");
        let old_path = root.join("main.rs");
        let new_path = root.join("renamed.rs");
        let installer_done = Instant::now() + Duration::from_secs(10);
        while app
            .state
            .lock()
            .projects
            .get(&project)
            .is_some_and(|proj| proj.watcher.is_none())
        {
            assert!(
                Instant::now() < installer_done,
                "installer never installed the watcher"
            );
            let _ = app.poll_events(Duration::from_millis(20));
        }
        let _ = app.poll_events(Duration::from_millis(200));
        std::fs::rename(&old_path, &new_path).expect("physical rename");
        std::fs::write(&old_path, "SENTINEL\n").expect("sentinel at old path");
        {
            let mut state = app.state.lock();
            let new_c = crate::canon(&new_path);
            if let Some(entry) = state.docs.get_mut(&doc) {
                entry.path = new_c.clone();
                entry.file_state.path = new_c;
            }
        }
        let applied = app.apply_code_action(doc, 0);
        assert!(
            applied.is_err(),
            "W24-M1 regression: apply_code_action(0) with stale plan URI after unrecorded repath returned Ok({applied:?}) and sentinel is now {:?}",
            std::fs::read_to_string(&old_path).unwrap_or_default()
        );
        assert_eq!(
            applied.unwrap_err().code,
            ErrorCode::Conflict,
            "W24-M1 regression: stale plan URI refusal must be E_CONFLICT"
        );
        assert_eq!(
            std::fs::read_to_string(&old_path).expect("sentinel"),
            "SENTINEL\n",
            "W24-M1 regression: apply mutated the sentinel at the old path"
        );
        assert_eq!(
            app.document_text(doc).expect("text"),
            "fn main() {}\n",
            "W24-M1 regression: apply mutated the mirror"
        );
        drop(app);
        let _ = std::fs::remove_dir_all(&dir);
    }
}

#[cfg(test)]
mod w18_tests {
    use super::*;
    use crate::types::TrustDecision;
    use scode_lsp::features::{
        ApplyPlan, IncomingEditOp, IncomingTextEdit, MemoryFileOps, PathPolicy, path_to_file_uri,
    };
    use std::path::PathBuf;

    fn test_base() -> PathBuf {
        std::env::var_os("TMPDIR")
            .map(PathBuf::from)
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or_else(|| {
                std::env::var_os("HOME")
                    .map(|h| PathBuf::from(h).join("cache/tmp"))
                    .unwrap_or_else(|| PathBuf::from("target/w18-unit-tests"))
            })
    }

    /// W18-L5: at the app layer, every op of an LSP plan must be
    /// contained in the issuing project (open edits already
    /// are, W15-L8; closed-file Create/Delete/Rename/Edit were
    /// not). A broad-policy plan (simulating a buggy or
    /// cross-project server plan built under a wider root) must
    /// be refused with Permission and mutate nothing outside.
    /// Pre-fix each op applied to the outside path.
    #[test]
    fn w18_l5_apply_plan_outside_project_refused() {
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        let dir = test_base().join(format!("w18-l5-{}-{stamp}", std::process::id()));
        let root = dir.join("proj");
        let storage = dir.join("storage");
        std::fs::create_dir_all(&root).expect("root");
        std::fs::create_dir_all(&storage).expect("storage");
        let outside = dir.join("outside.txt");
        std::fs::write(&outside, "hello\n").expect("outside fixture");
        let outside_del = dir.join("outside_del.txt");
        std::fs::write(&outside_del, "delete-me-not\n").expect("outside del fixture");
        let outside_mv = dir.join("outside_mv.txt");
        std::fs::write(&outside_mv, "move-me-not\n").expect("outside mv fixture");
        let app = crate::App::new(crate::AppConfig::with_storage_root(storage)).expect("app");
        let project = app
            .open_project(&root, TrustDecision::Untrusted)
            .expect("open untrusted");
        // Broad policy rooted at the parent: plans validate at
        // the LSP layer, so only the app-layer containment
        // check can refuse these.
        let policy = PathPolicy::new(vec![dir.clone()], Vec::new());
        let source = MemoryFileOps::new();
        let uri = |p: &std::path::Path| -> Box<str> { path_to_file_uri(p).into_boxed_str() };
        let edit_range = LineColRange {
            start: LineCol::new(0, 0),
            end: LineCol::new(0, 1),
        };
        // 1. Edit a closed file outside the project.
        let plan = ApplyPlan::validated(
            &[IncomingEditOp::Text {
                uri: uri(&outside),
                version: None,
                position_encoding: scode_lsp::PositionEncoding::Utf16,
                edits: vec![IncomingTextEdit {
                    range: edit_range,
                    new_text: "X".into(),
                }],
            }],
            &source,
            &policy,
        )
        .expect("broad-policy plan builds");
        let err = {
            let mut state = app.state.lock();
            apply_plan_locked(&mut state, project, &plan, EditOrigin::Lsp)
                .expect_err("outside edit must be refused")
        };
        assert_eq!(
            err.code,
            ErrorCode::Permission,
            "W18-L5: outside Edit must be Permission, got {err:?}"
        );
        assert_eq!(
            std::fs::read_to_string(&outside).expect("outside after edit attempt"),
            "hello\n",
            "W18-L5 regression: outside closed file was edited by a cross-project plan"
        );
        // 2. Create outside the project.
        let created = dir.join("created_outside.txt");
        let plan = ApplyPlan::validated(
            &[IncomingEditOp::Create { uri: uri(&created) }],
            &source,
            &policy,
        )
        .expect("broad-policy create plan builds");
        let err = {
            let mut state = app.state.lock();
            apply_plan_locked(&mut state, project, &plan, EditOrigin::Lsp)
                .expect_err("outside create must be refused")
        };
        assert_eq!(err.code, ErrorCode::Permission, "outside Create: {err:?}");
        assert!(
            !created.exists(),
            "W18-L5 regression: outside Create created a file"
        );
        // 3. Delete (trash) outside the project.
        let plan = ApplyPlan::validated(
            &[IncomingEditOp::Delete {
                uri: uri(&outside_del),
            }],
            &source,
            &policy,
        )
        .expect("broad-policy delete plan builds");
        let err = {
            let mut state = app.state.lock();
            apply_plan_locked(&mut state, project, &plan, EditOrigin::Lsp)
                .expect_err("outside delete must be refused")
        };
        assert_eq!(err.code, ErrorCode::Permission, "outside Delete: {err:?}");
        assert_eq!(
            std::fs::read_to_string(&outside_del).expect("outside del after attempt"),
            "delete-me-not\n",
            "W18-L5 regression: outside Delete removed the file"
        );
        // 4. Rename from outside into the project.
        let stolen = root.join("stolen.txt");
        let plan = ApplyPlan::validated(
            &[IncomingEditOp::Rename {
                old_uri: uri(&outside_mv),
                new_uri: uri(&stolen),
            }],
            &source,
            &policy,
        )
        .expect("broad-policy rename plan builds");
        let err = {
            let mut state = app.state.lock();
            apply_plan_locked(&mut state, project, &plan, EditOrigin::Lsp)
                .expect_err("outside rename must be refused")
        };
        assert_eq!(err.code, ErrorCode::Permission, "outside Rename: {err:?}");
        assert!(
            outside_mv.exists() && !stolen.exists(),
            "W18-L5 regression: outside Rename moved the file (outside exists={}, stolen exists={})",
            outside_mv.exists(),
            stolen.exists()
        );
        drop(app);
        let _ = std::fs::remove_dir_all(&dir);
    }
}

#[cfg(test)]
mod w20_tests {
    use super::*;
    use crate::types::{AppEvent, TrustDecision};
    use scode_lsp::mock_server::{mock_args, mock_exe};
    use scode_lsp::router::{Recipe, Recipes};
    use std::path::PathBuf;
    use std::time::Instant;

    fn w20_fixture(script: &str) -> (crate::App, PathBuf, PathBuf) {
        let base = std::env::var_os("TMPDIR")
            .map(PathBuf::from)
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or_else(|| {
                std::env::var_os("HOME")
                    .map(|h| PathBuf::from(h).join("cache/tmp"))
                    .unwrap_or_else(|| PathBuf::from("target/w20-unit-tests"))
            });
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        let dir = base.join(format!("w20-unit-{}-{stamp}", std::process::id()));
        let root = dir.join("proj");
        let storage = dir.join("storage");
        std::fs::create_dir_all(&root).expect("root");
        std::fs::create_dir_all(&storage).expect("storage");
        std::fs::write(root.join("main.rs"), "fn main() {}\n").expect("fixture");
        let record = dir.join("record.txt");
        let mut recipe = Recipe::new("mock", &mock_exe().to_string_lossy(), &["rust"]);
        recipe.args = mock_args();
        recipe.env.insert("SCODE_MOCK_LSP".into(), script.into());
        recipe.env.insert(
            "SCODE_MOCK_RECORD".into(),
            record.to_string_lossy().into_owned().into_boxed_str(),
        );
        let mut recipes = Recipes::empty();
        recipes.upsert(recipe);
        let app =
            crate::App::new(crate::AppConfig::with_storage_root(storage).with_recipes(recipes))
                .expect("app");
        (app, dir, root)
    }

    /// W20-L1 regression (red on pre-fix code): the completion
    /// task reads is_cancelled BEFORE the state lock, then
    /// re-reads it as the push stamp after. Holding the state
    /// lock here parks the task between the two reads exactly
    /// like revoke_trust does (it holds the lock, then sets
    /// the flag via cancel_for_docs): setting the flag while
    /// parked made wait() deliver Ok while poll stale-drops
    /// the same result. Post-fix there is one flag read after
    /// the rev check, so both channels agree (Cancelled +
    /// StaleDropped).
    #[test]
    fn w20_l1_revoke_at_completion_channels_agree_regression() {
        let (app, dir, root) = w20_fixture("delay_completion");
        let project = app
            .open_project(&root, TrustDecision::Trusted)
            .expect("open");
        let doc = app
            .open_document(project, &root.join("main.rs"))
            .expect("doc");
        let deadline = Instant::now() + Duration::from_secs(10);
        while app.diagnostics(doc).is_empty() {
            assert!(Instant::now() < deadline, "diagnostics never arrived");
            std::thread::sleep(Duration::from_millis(10));
        }
        let pend = app
            .completion(doc, LineCol::new(0, 3))
            .expect("issue completion");
        std::thread::sleep(Duration::from_millis(150));
        {
            let _guard = app.state.lock();
            std::thread::sleep(Duration::from_millis(1200));
            assert!(app.cancel(pend.id()), "cancel not registered");
        }
        let res = pend.wait(Duration::from_secs(10)).expect("wait result");
        assert_eq!(
            res.unwrap_err().code,
            ErrorCode::Cancelled,
            "W20-L1 regression: wait() delivered Ok/items while poll stale-drops the same completion (flag read before the lock, stamp re-read after)"
        );
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            let batch = app.poll_events(Duration::from_millis(50));
            let mut stale = false;
            for ev in &batch {
                if let AppEvent::Completed(c) = ev
                    && c.request == pend.id()
                {
                    panic!(
                        "W20-L1 regression: poll delivered Completed({:?}) for a request wait() saw as Cancelled",
                        c.result
                    );
                }
                if let AppEvent::StaleDropped { request, .. } = ev
                    && *request == pend.id()
                {
                    stale = true;
                }
            }
            if stale {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "cancelled completion never surfaced in poll"
            );
        }
        drop(app);
        let _ = std::fs::remove_dir_all(&dir);
    }
}

#[cfg(test)]
mod w31_o1_tests {
    use super::*;

    fn oracle_evolving(
        pre_text: &str,
        edits: &[TextEdit],
    ) -> ScodeResult<Vec<scode_syntax::InputEdit>> {
        let mut evolving = pre_text.to_string();
        let mut shift_utf16: i64 = 0;
        let mut out: Vec<scode_syntax::InputEdit> = Vec::new();
        for edit in edits {
            if edit.is_noop() {
                continue;
            }
            let start16 = i64::from(edit.start_utf16)
                .checked_add(shift_utf16)
                .and_then(|v| usize::try_from(v).ok())
                .ok_or_else(|| ScodeError::new(ErrorCode::Parse, "syntax edit offset overflow"))?;
            let end16 = i64::from(edit.end_utf16)
                .checked_add(shift_utf16)
                .and_then(|v| usize::try_from(v).ok())
                .ok_or_else(|| ScodeError::new(ErrorCode::Parse, "syntax edit offset overflow"))?;
            let start_byte = scode_doc::utf16_to_byte_in_str(&evolving, start16)?;
            let end_byte = scode_doc::utf16_to_byte_in_str(&evolving, end16)?;
            let range = ByteRange {
                start: u32::try_from(start_byte).map_err(|_| {
                    ScodeError::new(ErrorCode::Parse, "syntax edit byte offset overflow")
                })?,
                end: u32::try_from(end_byte).map_err(|_| {
                    ScodeError::new(ErrorCode::Parse, "syntax edit byte offset overflow")
                })?,
            };
            out.push(scode_syntax::input_edit(&evolving, range, &edit.new_text)?);
            evolving.replace_range(start_byte..end_byte, &edit.new_text);
            let new16 = i64::try_from(edit.new_text.encode_utf16().count()).unwrap_or(i64::MAX);
            let old16 = i64::from(edit.end_utf16) - i64::from(edit.start_utf16);
            shift_utf16 = shift_utf16.saturating_add(new16.saturating_sub(old16));
        }
        Ok(out)
    }

    fn lcg(state: &mut u64) -> u64 {
        *state = state
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        *state >> 33
    }

    fn build_case(seed: &[u8]) -> (String, Vec<TextEdit>) {
        let mut st: u64 = 0x0123_4567_89ab_cdef;
        for b in seed {
            st = st
                .wrapping_mul(6364136223846793005)
                .wrapping_add(u64::from(*b).wrapping_add(1));
        }
        if seed.is_empty() {
            st ^= 0xa5a5_5a5a_1234_5678;
        }
        let pieces = [
            "alpha ",
            "beta\n",
            "fn x() { return 1; }\n",
            "\u{3bb}\u{3b1}\u{3bc}\u{3b2}\u{3b3} ",
            "\u{1f600}\n",
            "value = 42;\n",
            "no_newline_tail",
            "tab\tcol\n",
            "\u{65e5}\u{672c}\u{8a9e}\n",
            "\r\nline\r\n",
        ];
        let new_pool = [
            "x",
            "\n",
            "x\ny\n",
            "",
            "zz",
            "  ",
            "line\nline\n",
            "end",
            "\u{1f600}\u{65e5}",
            "\r\n",
        ];
        let mut text = String::new();
        let nlines = 1 + (lcg(&mut st) % 30) as usize;
        for _ in 0..nlines {
            text.push_str(pieces[(lcg(&mut st) as usize) % pieces.len()]);
        }
        let mut positions: Vec<usize> = text.char_indices().map(|(i, _)| i).collect();
        positions.push(text.len());
        positions.sort_unstable();
        positions.dedup();
        let nedits = 1 + (lcg(&mut st) % 4) as usize;
        let mut chosen: Vec<usize> = Vec::new();
        for _ in 0..nedits * 2 {
            chosen.push(positions[(lcg(&mut st) as usize) % positions.len()]);
        }
        chosen.sort_unstable();
        chosen.dedup();
        if chosen.len() < 2 {
            chosen = vec![0, text.len()];
        }
        let utf16_of = |b: usize| text[..b].encode_utf16().count() as u32;
        let mut edits: Vec<TextEdit> = Vec::new();
        let mut i = 0usize;
        while i + 1 < chosen.len() {
            let nt = new_pool[(lcg(&mut st) as usize) % new_pool.len()];
            edits.push(TextEdit {
                start_utf16: utf16_of(chosen[i]),
                end_utf16: utf16_of(chosen[i + 1]),
                new_text: nt.into(),
            });
            i += 2;
        }
        if edits.is_empty() {
            let mid = positions[positions.len() / 2];
            edits.push(TextEdit {
                start_utf16: utf16_of(mid),
                end_utf16: utf16_of(mid),
                new_text: "ins\n".into(),
            });
        }
        (text, edits)
    }

    proptest::proptest! {
        #[test]
        fn w31_input_edits_matches_evolving_oracle(
            seed in proptest::collection::vec(0u8..=255, 0..48)
        ) {
            let (text, edits) = build_case(&seed);
            let got = input_edits_for_delta(&text, &edits);
            let want = oracle_evolving(&text, &edits);
            assert_eq!(
                format!("{:?}", got),
                format!("{:?}", want),
                "text={text:?} edits={edits:?}"
            );
        }
    }
}
#[cfg(test)]
mod w31b_tests {
    use super::*;

    fn w31b_voluntary_self() -> Option<u64> {
        let link = std::fs::read_link("/proc/thread-self").ok()?;
        let tid = link
            .components()
            .next_back()?
            .as_os_str()
            .to_string_lossy()
            .parse::<u64>()
            .ok()?;
        let status = std::fs::read_to_string(format!("/proc/self/task/{tid}/status")).ok()?;
        for line in status.lines() {
            if let Some(rest) = line.strip_prefix("voluntary_ctxt_switches:") {
                return rest.trim().parse::<u64>().ok();
            }
        }
        None
    }

    #[test]
    fn w31b_x12_cancel_wait_idle_wakeups() {
        let flag = Arc::new(CancelSignal::new());
        let setter = Arc::clone(&flag);
        let worker_flag = Arc::clone(&flag);
        let delta_slot = Arc::new(std::sync::Mutex::new(None::<u64>));
        let worker_slot = Arc::clone(&delta_slot);
        let handle = std::thread::spawn(move || {
            let rt = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .expect("runtime");
            rt.block_on(async move {
                let task = tokio::spawn(cancel_wait(worker_flag));
                tokio::time::sleep(Duration::from_millis(200)).await;
                let before = w31b_voluntary_self().expect("voluntary before");
                tokio::time::sleep(Duration::from_secs(2)).await;
                let after = w31b_voluntary_self().expect("voluntary after");
                *worker_slot.lock().unwrap_or_else(|e| e.into_inner()) =
                    Some(after.saturating_sub(before));
                setter.set();
                let outcome = tokio::time::timeout(Duration::from_secs(1), task).await;
                assert!(
                    matches!(outcome, Ok(Ok(()))),
                    "w31b X12 guard: cancel_wait must return promptly after flag set: {outcome:?}"
                );
            });
        });
        handle.join().expect("worker join");
        let delta = delta_slot
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .expect("measured delta");
        assert!(
            delta <= 20,
            "w31b X12 regression: voluntary context switches on cancel_wait thread over 2s idle window: {delta} (bound 20; pre-fix 2ms poll ~1000)"
        );
    }
}

#[cfg(test)]
mod h16_tests {
    use super::*;
    use crate::types::TrustDecision;
    use scode_lsp::features::{
        ApplyPlan, IncomingEditOp, MemoryFileOps, PathPolicy, convert_workspace_edit,
        path_to_file_uri,
    };
    use scode_lsp::lsp_types::{Position, Range, TextEdit, Url, WorkspaceEdit};
    use std::collections::HashMap;

    #[test]
    fn closed_file_plan_from_utf8_server_edits_exact_bytes() {
        let dir = std::env::temp_dir().join(format!("h16-app-{}", std::process::id()));
        let root = dir.join("proj");
        let storage = dir.join("storage");
        std::fs::create_dir_all(&root).expect("root");
        std::fs::create_dir_all(&storage).expect("storage");
        let file = root.join("closed.rs");
        std::fs::write(&file, "let —x = 1;\n").expect("fixture");
        let app = crate::App::new(crate::AppConfig::with_storage_root(storage)).expect("app");
        let project = app
            .open_project(&root, TrustDecision::Untrusted)
            .expect("open");
        let uri = path_to_file_uri(&file);
        let edit = WorkspaceEdit {
            changes: Some(HashMap::from([(
                Url::parse(&uri).expect("uri"),
                vec![TextEdit {
                    range: Range::new(Position::new(0, 7), Position::new(0, 8)),
                    new_text: "y".into(),
                }],
            )])),
            document_changes: None,
            change_annotations: None,
        };
        let ops = convert_workspace_edit(&edit, &|_| None, scode_lsp::PositionEncoding::Utf8)
            .expect("convert");
        let plan = ApplyPlan::validated(
            &ops,
            &MemoryFileOps::new(),
            &PathPolicy::new(vec![root.clone()], vec![]),
        )
        .expect("plan");
        {
            let mut state = app.state.lock();
            apply_plan_locked(&mut state, project, &plan, EditOrigin::Lsp).expect("apply");
        }
        assert_eq!(
            std::fs::read(&file).expect("after"),
            "let —y = 1;\n".as_bytes(),
            "H16: closed non-ASCII file must be edited at the server's UTF-8 byte column"
        );
        drop(app);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn closed_file_edit_that_cannot_be_reencoded_is_refused() {
        let dir = std::env::temp_dir().join(format!("h16-app-enc-{}", std::process::id()));
        let root = dir.join("proj");
        let storage = dir.join("storage");
        std::fs::create_dir_all(&root).expect("root");
        std::fs::create_dir_all(&storage).expect("storage");
        let file = root.join("latin1.txt");
        let original: &[u8] = b"caf\xE9 bar\n";
        std::fs::write(&file, original).expect("fixture");
        assert_eq!(
            scode_workspace::decode(original).encoding,
            scode_workspace::Encoding::Latin1,
            "fixture must decode as Latin-1"
        );
        let app = crate::App::new(crate::AppConfig::with_storage_root(storage)).expect("app");
        let project = app
            .open_project(&root, TrustDecision::Untrusted)
            .expect("open");
        let plan = ApplyPlan::validated(
            &[IncomingEditOp::Text {
                uri: path_to_file_uri(&file).into_boxed_str(),
                version: None,
                position_encoding: scode_lsp::PositionEncoding::Utf16,
                edits: vec![IncomingTextEdit {
                    range: LineColRange::new_unchecked_ordered(
                        LineCol::new(0, 5),
                        LineCol::new(0, 8),
                    ),
                    new_text: "\u{1F600}".into(),
                }],
            }],
            &MemoryFileOps::new(),
            &PathPolicy::new(vec![root.clone()], vec![]),
        )
        .expect("plan");
        let err = {
            let mut state = app.state.lock();
            apply_plan_locked(&mut state, project, &plan, EditOrigin::Lsp)
                .expect_err("unmappable edit must be refused")
        };
        assert_eq!(err.code, ErrorCode::Encoding, "{err}");
        assert_eq!(std::fs::read(&file).expect("after"), original);
        drop(app);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
