//! Find/replace in a document, workspace + structural search,
//! quick open and the command palette.

use crate::App;
use crate::project::doc_locked;
use crate::state::AppState;
use crate::types::{
    DocHandle, EditOrigin, FindCase, FindMatch, FindQuery, ProjectHandle, ReplaceScope,
};
use scode_proto::{ErrorCode, LineColRange, ScodeError, ScodeResult, TextEdit, Utf16Range};
use scode_search::{
    CancelToken, CollectSink, FileMatch, PaletteMatcher, SearchReport, StructuralMatch,
    StructuralQuery, StructuralSink, TextQuery, search_slice_compiled, search_structural,
    search_structural_text, search_text,
};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

pub(crate) const MAX_FIND_MATCHES: usize = 10_000;

/// Outcome of a workspace text search.
#[derive(Clone, Debug, PartialEq)]
pub struct WorkspaceSearchOutcome {
    /// Engine counters (includes the `partial` index flag).
    pub report: SearchReport,
    /// Matches in emission order.
    pub matches: Vec<FileMatch>,
}

/// Outcome of a structural search.
#[derive(Clone, Debug, PartialEq)]
pub struct StructuralSearchOutcome {
    /// Engine counters.
    pub report: SearchReport,
    /// Matches in emission order.
    pub matches: Vec<StructuralMatch>,
}

/// Editor edits produced for one open document by a structural rewrite.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StructuralOpenEdits {
    /// Open document handle.
    pub doc: DocHandle,
    /// Document path.
    pub path: PathBuf,
    /// Applied mirror edits the Editor must apply.
    pub edits: Vec<TextEdit>,
}

/// Outcome of applying structural rewrite matches.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct StructuralRewriteReport {
    /// Paths rewritten (sorted).
    pub edited_paths: Vec<PathBuf>,
    /// Editor edits for open documents.
    pub open_edits: Vec<StructuralOpenEdits>,
    /// Number of text edits applied.
    pub edits_applied: usize,
}

struct CollectStructural {
    matches: Vec<StructuralMatch>,
}

struct ClosedWrite {
    path: PathBuf,
    original: Vec<u8>,
    written: Vec<u8>,
}

fn rollback_closed_rewrites(fs: &dyn scode_workspace::FileSystem, applied: &[ClosedWrite]) {
    for write in applied.iter().rev() {
        let unchanged_since_write = fs
            .read(&write.path, crate::project::MAX_DOC_BYTES)
            .map(|current| current.as_slice() == write.written.as_slice())
            .unwrap_or(false);
        if unchanged_since_write {
            let _ = fs.write_atomic(
                &write.path,
                &write.original,
                scode_workspace::WriteOptions::default(),
            );
        }
    }
}

fn rollback_open_rewrites(state: &mut AppState, applied: &[(DocHandle, Vec<TextEdit>, String)]) {
    for (doc, edits, original) in applied.iter().rev() {
        if let Ok(inverse) = crate::features::inverse_edits(original, edits) {
            let _ =
                crate::project::apply_edits_locked(state, *doc, &inverse, EditOrigin::Programmatic);
        }
    }
}

impl StructuralSink for CollectStructural {
    fn on_file(&mut self, _path: &Path) -> bool {
        true
    }
    fn on_match(&mut self, m: &StructuralMatch) -> bool {
        self.matches.push(m.clone());
        true
    }
    fn on_file_done(&mut self, _path: &Path, _matches: &[StructuralMatch]) {}
}

fn build_regex(q: &FindQuery) -> ScodeResult<regex::Regex> {
    if q.pattern.is_empty() {
        return Err(ScodeError::new(
            ErrorCode::Parse,
            "find pattern must not be empty",
        ));
    }
    if q.pattern.len() > 4096 {
        return Err(ScodeError::new(
            ErrorCode::Parse,
            "find pattern exceeds 4096 bytes",
        ));
    }
    let insensitive = match q.case {
        FindCase::Sensitive => false,
        FindCase::Insensitive => true,
        FindCase::Smart => !q.pattern.chars().any(char::is_uppercase),
    };
    let body = if q.is_regex {
        q.pattern.clone()
    } else {
        regex::escape(&q.pattern)
    };
    let wrapped = if q.whole_word {
        format!(r"\b(?:{body})\b")
    } else {
        body
    };
    let mut builder = regex::RegexBuilder::new(&wrapped);
    builder.case_insensitive(insensitive);
    builder.build().map_err(|e| {
        ScodeError::new(
            ErrorCode::Parse,
            format!("invalid find pattern {:?}: {e}", q.pattern),
        )
    })
}

struct IncrementalLineCol {
    cursor_byte: usize,
    cursor16: usize,
    line: u32,
    line_start16: usize,
}

impl IncrementalLineCol {
    fn new() -> Self {
        Self {
            cursor_byte: 0,
            cursor16: 0,
            line: 0,
            line_start16: 0,
        }
    }

    fn advance(&mut self, text: &str, byte: usize) -> (u32, scode_proto::LineCol) {
        if byte < self.cursor_byte {
            self.cursor_byte = 0;
            self.cursor16 = 0;
            self.line = 0;
            self.line_start16 = 0;
        }
        let seg = &text[self.cursor_byte..byte];
        let seg16 = scode_doc::utf16_len_str(seg);
        let s16 = self.cursor16 + seg16;
        let nls = memchr::memchr_iter(b'\n', seg.as_bytes()).count();
        if nls > 0 {
            self.line += u32::try_from(nls).unwrap_or(u32::MAX);
            if let Some(last) = memchr::memrchr(b'\n', seg.as_bytes()) {
                let tail16 = scode_doc::utf16_len_str(&seg[last + 1..]);
                self.line_start16 = s16 - tail16;
            }
        }
        self.cursor_byte = byte;
        self.cursor16 = s16;
        (
            u32::try_from(s16).unwrap_or(u32::MAX),
            scode_proto::LineCol {
                line: self.line,
                column_utf16: u32::try_from(s16 - self.line_start16).unwrap_or(u32::MAX),
            },
        )
    }
}

fn find_locked(state: &AppState, doc: DocHandle, q: &FindQuery) -> ScodeResult<Vec<FindMatch>> {
    let entry = state
        .docs
        .get(&doc)
        .ok_or_else(|| ScodeError::new(ErrorCode::NotFound, "document not found"))?;
    let re = build_regex(q)?;
    let text = entry.doc.text();
    let mut out = Vec::new();
    let mut conv = IncrementalLineCol::new();
    for cap in re.captures_iter(&text) {
        if out.len() >= MAX_FIND_MATCHES {
            break;
        }
        let m = match cap.get(0) {
            Some(m) => m,
            None => continue,
        };
        let (s16, s_line_col) = conv.advance(&text, m.start());
        let (e16, e_line_col) = conv.advance(&text, m.end());
        out.push(FindMatch {
            range: Utf16Range {
                start: s16,
                end: e16,
            },
            line_col: LineColRange {
                start: s_line_col,
                end: e_line_col,
            },
            matched_text: m.as_str().into(),
        });
    }
    Ok(out)
}

impl App {
    /// Finds matches in one document (regex or literal, UTF-16
    /// ranges, sorted, capped at 10 000). `$1`-style group
    /// expansion applies only to regex *replacement* (see
    /// `replace_in_document`).
    pub fn find_in_document(&self, doc: DocHandle, q: &FindQuery) -> ScodeResult<Vec<FindMatch>> {
        let mut state = self.state.lock();
        crate::shared::drain_shared_doc_locked(&mut state, doc);
        find_locked(&state, doc, q)
    }

    /// Replaces matches in one document and applies the edits
    /// to the mirror (returned for the Editor). Regex
    /// replacements expand `$1`/`${name}`/`$$` (regex crate
    /// semantics); literal replacements are verbatim.
    pub fn replace_in_document(
        &self,
        doc: DocHandle,
        q: &FindQuery,
        replacement: &str,
        scope: ReplaceScope,
    ) -> ScodeResult<Vec<TextEdit>> {
        let mut state = self.state.lock();
        let entry = doc_locked(&mut state, doc)?;
        let re = build_regex(q)?;
        let text = entry.doc.text();
        let shared = entry.doc.is_shared();
        let mut edits: Vec<TextEdit> = Vec::new();
        let mut conv = IncrementalLineCol::new();
        for (count, cap) in re.captures_iter(&text).enumerate() {
            if count >= MAX_FIND_MATCHES {
                break;
            }
            let m = match cap.get(0) {
                Some(m) => m,
                None => continue,
            };
            u32::try_from(m.start())
                .map_err(|_| ScodeError::new(ErrorCode::Parse, "match offset overflow"))?;
            u32::try_from(m.end())
                .map_err(|_| ScodeError::new(ErrorCode::Parse, "match offset overflow"))?;
            let (s16, _) = conv.advance(&text, m.start());
            let (e16, _) = conv.advance(&text, m.end());
            let wanted = match scope {
                ReplaceScope::All => true,
                ReplaceScope::One { range } => range.start == s16 && range.end == e16,
            };
            if !wanted {
                continue;
            }
            let new_text: String = if q.is_regex {
                let mut dst = String::new();
                cap.expand(replacement, &mut dst);
                dst
            } else {
                replacement.to_string()
            };
            edits.push(TextEdit {
                start_utf16: s16,
                end_utf16: e16,
                new_text: new_text.into(),
            });
            if matches!(scope, ReplaceScope::One { .. }) {
                break;
            }
        }
        if edits.is_empty() {
            return Err(ScodeError::new(
                ErrorCode::NotFound,
                "no match in scope to replace",
            ));
        }
        let applied = crate::project::apply_edits_locked(
            &mut state,
            doc,
            &edits,
            crate::types::EditOrigin::Replace,
        )?;
        Ok(if shared { Vec::new() } else { applied })
    }

    /// Workspace text search over the project (index-backed when
    /// ready; `report.partial` surfaces incomplete index scans).
    /// Open dirty documents are searched from their mirror text
    /// (W14 task 4, VS Code parity: a dirty buffer is the file's
    /// current content) via `search_slice`; their on-disk hits
    /// are dropped so each file reports mirror content only.
    /// Include/exclude globs select on-disk files; dirty buffers
    /// are explicit open files and are slice-searched regardless
    /// (pattern/case/whole-word/max-results still apply).
    pub fn search_workspace(
        &self,
        p: ProjectHandle,
        q: &TextQuery,
        cancel: CancelToken,
    ) -> ScodeResult<WorkspaceSearchOutcome> {
        // W15 M7: snapshot under the lock, then DROP it before
        // the (potentially multi-second) synchronous scan.
        // Pre-fix the app mutex was held for the whole search,
        // stalling poll/events/every other operation.
        let (index, root, dirty, effective) = {
            let mut state = self.state.lock();
            crate::shared::drain_all_shared_locked(&mut state);
            let proj = state
                .projects
                .get(&p)
                .ok_or_else(|| ScodeError::new(ErrorCode::NotFound, "project not found"))?;
            let mut dirty: Vec<(PathBuf, String)> = state
                .docs
                .values()
                .filter(|d| d.project == p && d.doc.is_dirty() && !d.is_detached())
                .map(|d| (d.path.clone(), d.doc.text()))
                .collect();
            dirty.sort_by(|a, b| a.0.cmp(&b.0));
            let effective = crate::intel::effective_query(q, &state.settings);
            (proj.index.clone(), proj.root.clone(), dirty, effective)
        };
        let q = &effective;
        let dirty_paths: Vec<PathBuf> = dirty.iter().map(|(path, _)| path.clone()).collect();
        let mut sink = CollectSink::new();
        let mut report = match index.as_deref() {
            Some(idx) => search_text(Some(idx), &root, q, &mut sink, &cancel, 0)?,
            None => search_text(None, &root, q, &mut sink, &cancel, 0)?,
        };
        let disk_seen = sink.files.clone();
        let mut matches = sink.matches;
        matches.retain(|m| !dirty_paths.contains(&m.path));
        if q.max_results > 0 {
            let compiled = q.validate()?;
            for (path, text) in &dirty {
                if matches.len() >= q.max_results {
                    report.truncated = true;
                    break;
                }
                let remaining = q.max_results - matches.len();
                let mut slice_sink = CollectSink::new();
                let slice_report = search_slice_compiled(
                    path,
                    text.as_bytes(),
                    &compiled,
                    remaining,
                    &mut slice_sink,
                    &cancel,
                )?;
                if !disk_seen.contains(path) {
                    report.files = report.files.saturating_add(1);
                }
                report.binary_skipped = report
                    .binary_skipped
                    .saturating_add(slice_report.binary_skipped);
                report.cancelled = report.cancelled || slice_report.cancelled;
                report.truncated = report.truncated || slice_report.truncated;
                matches.extend(slice_sink.matches);
            }
        }
        report.matches = matches.len();
        // W16-L4: the snapshot outlived a close during the scan;
        // a closed project must not return Ok results.
        {
            let state = self.state.lock();
            if !state.projects.contains_key(&p) {
                return Err(ScodeError::new(ErrorCode::NotFound, "project not found"));
            }
        }
        Ok(WorkspaceSearchOutcome { report, matches })
    }

    /// ast-grep structural search over the project.
    pub fn structural_search(
        &self,
        p: ProjectHandle,
        q: &StructuralQuery,
        cancel: CancelToken,
    ) -> ScodeResult<StructuralSearchOutcome> {
        let (index, root, registry, dirty) = {
            let mut state = self.state.lock();
            crate::shared::drain_all_shared_locked(&mut state);
            let proj = state
                .projects
                .get(&p)
                .ok_or_else(|| ScodeError::new(ErrorCode::NotFound, "project not found"))?;
            let mut dirty: Vec<(PathBuf, String)> = state
                .docs
                .values()
                .filter(|d| d.project == p && d.doc.is_dirty() && !d.is_detached())
                .map(|d| (d.path.clone(), d.doc.text()))
                .collect();
            dirty.sort_by(|a, b| a.0.cmp(&b.0));
            (
                proj.index.clone(),
                proj.root.clone(),
                state.registry.clone(),
                dirty,
            )
        };
        let mut sink = CollectStructural {
            matches: Vec::new(),
        };
        let mut report = match index.as_deref() {
            Some(idx) => search_structural(Some(idx), &root, &registry, q, &mut sink, &cancel, 0)?,
            None => search_structural(None, &root, &registry, q, &mut sink, &cancel, 0)?,
        };
        let dirty_paths: Vec<PathBuf> = dirty.iter().map(|(path, _)| path.clone()).collect();
        let mut matches = sink.matches;
        matches.retain(|m| !dirty_paths.contains(&m.path));
        if q.max_results > 0 {
            for (path, text) in &dirty {
                if matches.len() >= q.max_results {
                    report.truncated = true;
                    break;
                }
                if !q.opt_in_large && text.len() as u64 > scode_search::MAX_STRUCTURAL_FILE_BYTES {
                    continue;
                }
                let slice = search_structural_text(path, text, &registry, q, &cancel)?;
                matches.extend(slice);
                if !cancel.is_current(cancel.generation()) {
                    break;
                }
            }
        }
        if matches.len() > q.max_results {
            matches.truncate(q.max_results);
            report.truncated = true;
        }
        report.matches = matches.len();
        // W16-L4: same close-during-scan recheck as text search.
        {
            let state = self.state.lock();
            if !state.projects.contains_key(&p) {
                return Err(ScodeError::new(ErrorCode::NotFound, "project not found"));
            }
        }
        Ok(StructuralSearchOutcome { report, matches })
    }

    /// Applies structural rewrite matches atomically: open
    /// documents through the mirror (returning Editor edits),
    /// closed files via backed-up atomic writes, with rollback of
    /// every applied write on any failure. A rollback never
    /// overwrites a closed file that changed again after our
    /// write. Matches must carry `fix_preview`, still match the
    /// current text and stay inside the project. Shared NSH
    /// buffers are drained first; a mirror still pending is
    /// `E_CONFLICT`. Disk reads and writes happen outside the
    /// app lock.
    pub fn apply_structural_rewrite(
        &self,
        p: ProjectHandle,
        matches: &[StructuralMatch],
    ) -> ScodeResult<StructuralRewriteReport> {
        struct Target {
            path: PathBuf,
            matches: Vec<StructuralMatch>,
            open_doc: Option<DocHandle>,
            mirror_text: String,
        }
        struct Prepared {
            path: PathBuf,
            fixed_text: String,
            edits: Vec<TextEdit>,
            open_doc: Option<DocHandle>,
            original_text: String,
        }
        if matches.is_empty() {
            return Ok(StructuralRewriteReport::default());
        }
        let (fs, backups_dir, targets) = {
            let mut state = self.state.lock();
            crate::shared::drain_all_shared_locked(&mut state);
            let proj = state
                .projects
                .get(&p)
                .ok_or_else(|| ScodeError::new(ErrorCode::NotFound, "project not found"))?;
            let root = proj.root.clone();
            let mut groups: BTreeMap<PathBuf, Vec<StructuralMatch>> = BTreeMap::new();
            for m in matches {
                let resolved = crate::resolve_inside(&root, &m.path)?;
                let mut normalized = m.clone();
                normalized.path = resolved.clone();
                groups.entry(resolved).or_default().push(normalized);
            }
            let mut targets = Vec::with_capacity(groups.len());
            for (path, matches) in groups {
                let open_doc = state
                    .docs
                    .values()
                    .find(|d| d.project == p && d.path == path)
                    .map(|d| d.handle);
                let mirror_text = match open_doc {
                    Some(doc) => {
                        let entry = state.docs.get(&doc).ok_or_else(|| {
                            ScodeError::new(ErrorCode::NotFound, "document not found")
                        })?;
                        if entry.doc.pending() {
                            return Err(ScodeError::conflict(
                                "editor value is ahead of the mirror (pending); drain via document_edited before rewriting",
                            ));
                        }
                        entry.doc.text()
                    }
                    None => String::new(),
                };
                targets.push(Target {
                    path,
                    matches,
                    open_doc,
                    mirror_text,
                });
            }
            (
                Arc::clone(&state.fs),
                state.paths.backups_dir().to_path_buf(),
                targets,
            )
        };
        let mut prepared = Vec::with_capacity(targets.len());
        let mut originals = Vec::with_capacity(targets.len());
        for target in targets {
            let (original_text, original_bytes) = match target.open_doc {
                Some(_) => (target.mirror_text.clone(), None),
                None => {
                    let bytes = fs
                        .read(&target.path, crate::project::MAX_DOC_BYTES)?
                        .as_slice()
                        .to_vec();
                    let text = String::from_utf8(bytes.clone()).map_err(|_| {
                        ScodeError::new(
                            ErrorCode::Unsupported,
                            format!(
                                "structural rewrite requires UTF-8 text: {}",
                                target.path.display()
                            ),
                        )
                    })?;
                    (text, Some(bytes))
                }
            };
            let plan =
                scode_search::build_apply_plan(&target.path, &original_text, &target.matches)?;
            if let Some(bytes) = original_bytes {
                originals.push(ClosedWrite {
                    path: target.path.clone(),
                    original: bytes,
                    written: Vec::new(),
                });
            }
            prepared.push(Prepared {
                path: target.path,
                fixed_text: plan.fixed_text.to_string(),
                edits: plan.utf16_edits.iter().cloned().collect(),
                open_doc: target.open_doc,
                original_text,
            });
        }
        let mut report = StructuralRewriteReport::default();
        let mut applied_open: Vec<(DocHandle, Vec<TextEdit>, String)> = Vec::new();
        {
            let mut state = self.state.lock();
            if !state.projects.contains_key(&p) {
                return Err(ScodeError::new(ErrorCode::NotFound, "project not found"));
            }
            for item in prepared.iter().filter(|i| i.open_doc.is_some()) {
                let Some(doc) = item.open_doc else {
                    continue;
                };
                let entry = state
                    .docs
                    .get(&doc)
                    .ok_or_else(|| ScodeError::conflict("document closed during rewrite"))?;
                if entry.doc.pending() || entry.doc.text() != item.original_text {
                    return Err(ScodeError::conflict(format!(
                        "{} changed during the rewrite; search again",
                        item.path.display()
                    )));
                }
            }
            for item in prepared.iter().filter(|i| i.open_doc.is_some()) {
                let Some(doc) = item.open_doc else {
                    continue;
                };
                match crate::project::apply_edits_locked(
                    &mut state,
                    doc,
                    &item.edits,
                    EditOrigin::Programmatic,
                ) {
                    Ok(applied_edits) => {
                        report.edited_paths.push(item.path.clone());
                        report.edits_applied += item.edits.len();
                        report.open_edits.push(StructuralOpenEdits {
                            doc,
                            path: item.path.clone(),
                            edits: applied_edits.clone(),
                        });
                        applied_open.push((doc, applied_edits, item.original_text.clone()));
                    }
                    Err(err) => {
                        rollback_open_rewrites(&mut state, &applied_open);
                        return Err(err);
                    }
                }
            }
        }
        let closed: Vec<&Prepared> = prepared.iter().filter(|i| i.open_doc.is_none()).collect();
        let backups = scode_workspace::BackupManager::new(&backups_dir);
        let now_secs = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        let mut applied_closed: Vec<ClosedWrite> = Vec::new();
        for (item, original) in closed.iter().zip(originals.iter_mut()) {
            let written = item.fixed_text.as_bytes().to_vec();
            let result = backups
                .backup_before_first_write(&item.path, &original.original, now_secs)
                .and_then(|_| {
                    fs.write_atomic(
                        &item.path,
                        &written,
                        scode_workspace::WriteOptions::default(),
                    )
                });
            match result {
                Ok(_) => {
                    let _ = backups.mark_saved(&item.path, now_secs);
                    report.edited_paths.push(item.path.clone());
                    report.edits_applied += item.edits.len();
                    applied_closed.push(ClosedWrite {
                        path: item.path.clone(),
                        original: std::mem::take(&mut original.original),
                        written,
                    });
                }
                Err(err) => {
                    rollback_closed_rewrites(fs.as_ref(), &applied_closed);
                    let mut state = self.state.lock();
                    rollback_open_rewrites(&mut state, &applied_open);
                    return Err(err);
                }
            }
        }
        Ok(report)
    }

    /// Quick-open scored file search (index-backed).
    pub fn quick_open(
        &self,
        p: ProjectHandle,
        query: &str,
        limit: usize,
    ) -> ScodeResult<Vec<scode_index::PathMatch>> {
        let index = {
            let state = self.state.lock();
            let proj = state
                .projects
                .get(&p)
                .ok_or_else(|| ScodeError::new(ErrorCode::NotFound, "project not found"))?;
            proj.index.clone()
        };
        let limit = limit.min(50);
        let result = match index.as_deref() {
            Some(idx) => idx.search_paths(query, limit),
            None => Ok(Vec::new()),
        };
        // W16-L4: same close-during-search recheck.
        {
            let state = self.state.lock();
            if !state.projects.contains_key(&p) {
                return Err(ScodeError::new(ErrorCode::NotFound, "project not found"));
            }
        }
        result
    }

    /// Fuzzy palette scoring over `commands` (indices + scores,
    /// best first). The matcher is built per call (the command
    /// list is caller-owned); empty query lists in order.
    #[must_use]
    pub fn palette(&self, commands: &[&str], query: &str, limit: usize) -> Vec<(usize, f32)> {
        PaletteMatcher::new(commands).match_query(query, limit)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rollback_keeps_concurrently_changed_closed_file() {
        let dir = std::env::temp_dir().join(format!("h17-rollback-{}", std::process::id()));
        let root = dir.join("proj");
        let storage = dir.join("storage");
        std::fs::create_dir_all(&root).expect("root");
        std::fs::create_dir_all(&storage).expect("storage");
        let file = root.join("a.rs");
        std::fs::write(&file, "let someone = 3;\n").expect("fixture");
        let app = crate::App::new(crate::AppConfig::with_storage_root(storage)).expect("app");
        let state = app.state.lock();
        rollback_closed_rewrites(
            state.fs.as_ref(),
            &[ClosedWrite {
                path: file.clone(),
                original: b"let x = 1;\n".to_vec(),
                written: b"let x = 2;\n".to_vec(),
            }],
        );
        drop(state);
        assert_eq!(
            std::fs::read_to_string(&file).expect("after"),
            "let someone = 3;\n",
            "rollback must not overwrite a file changed by someone else"
        );
        drop(app);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
