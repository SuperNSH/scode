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

fn rollback_structural_rewrite(
    state: &mut AppState,
    applied_open: &[(DocHandle, Vec<TextEdit>, String)],
    applied_closed: &[(PathBuf, Vec<u8>)],
) {
    for (doc, edits, original) in applied_open.iter().rev() {
        if let Ok(inverse) = crate::features::inverse_edits(original, edits) {
            let _ =
                crate::project::apply_edits_locked(state, *doc, &inverse, EditOrigin::Programmatic);
        }
    }
    for (path, original) in applied_closed.iter().rev() {
        let _ = state
            .fs
            .write_atomic(path, original, scode_workspace::WriteOptions::default());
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

    /// Applies structural rewrite matches atomically through the
    /// workspace layer: open documents through the mirror
    /// (returning Editor edits), closed files via atomic writes,
    /// with full rollback on any failure. Matches must carry
    /// `fix_preview` and stay inside the project.
    pub fn apply_structural_rewrite(
        &self,
        p: ProjectHandle,
        matches: &[StructuralMatch],
    ) -> ScodeResult<StructuralRewriteReport> {
        struct Prepared {
            path: PathBuf,
            fixed_text: String,
            edits: Vec<TextEdit>,
            open_doc: Option<DocHandle>,
            original_text: String,
            original_bytes: Option<Vec<u8>>,
        }
        if matches.is_empty() {
            return Ok(StructuralRewriteReport::default());
        }
        let mut state = self.state.lock();
        let root = state
            .projects
            .get(&p)
            .map(|proj| proj.root.clone())
            .ok_or_else(|| ScodeError::new(ErrorCode::NotFound, "project not found"))?;
        let mut groups: BTreeMap<PathBuf, Vec<StructuralMatch>> = BTreeMap::new();
        for m in matches {
            let resolved = crate::resolve_inside(&root, &m.path)?;
            let mut normalized = m.clone();
            normalized.path = resolved.clone();
            groups.entry(resolved).or_default().push(normalized);
        }
        let mut prepared = Vec::with_capacity(groups.len());
        for (path, group) in groups {
            let open_doc = state
                .docs
                .values()
                .find(|d| d.project == p && d.path == path)
                .map(|d| d.handle);
            let original_text = if let Some(doc) = open_doc {
                let entry = state
                    .docs
                    .get(&doc)
                    .ok_or_else(|| ScodeError::new(ErrorCode::NotFound, "document not found"))?;
                if !entry.doc.is_shared() && entry.doc.pending() {
                    return Err(ScodeError::conflict(
                        "editor value is ahead of the mirror (pending); drain via document_edited before rewriting",
                    ));
                }
                entry.doc.text()
            } else {
                let bytes = state
                    .fs
                    .read(&path, crate::project::MAX_DOC_BYTES)?
                    .as_slice()
                    .to_vec();
                String::from_utf8(bytes).map_err(|_| {
                    ScodeError::new(
                        ErrorCode::Unsupported,
                        format!("structural rewrite requires UTF-8 text: {}", path.display()),
                    )
                })?
            };
            let plan = scode_search::build_apply_plan(&path, &original_text, &group)?;
            let original_bytes = if open_doc.is_some() {
                None
            } else {
                Some(original_text.as_bytes().to_vec())
            };
            prepared.push(Prepared {
                path,
                fixed_text: plan.fixed_text.to_string(),
                edits: plan.utf16_edits.iter().cloned().collect(),
                open_doc,
                original_text,
                original_bytes,
            });
        }
        let mut report = StructuralRewriteReport::default();
        let mut applied_open: Vec<(DocHandle, Vec<TextEdit>, String)> = Vec::new();
        let mut applied_closed: Vec<(PathBuf, Vec<u8>)> = Vec::new();
        for item in &prepared {
            if let Some(doc) = item.open_doc {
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
                        rollback_structural_rewrite(&mut state, &applied_open, &applied_closed);
                        return Err(err);
                    }
                }
            } else {
                match state.fs.write_atomic(
                    &item.path,
                    item.fixed_text.as_bytes(),
                    scode_workspace::WriteOptions::default(),
                ) {
                    Ok(_) => {
                        report.edited_paths.push(item.path.clone());
                        report.edits_applied += item.edits.len();
                        applied_closed.push((
                            item.path.clone(),
                            item.original_bytes.clone().unwrap_or_default(),
                        ));
                    }
                    Err(err) => {
                        rollback_structural_rewrite(&mut state, &applied_open, &applied_closed);
                        return Err(err);
                    }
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
