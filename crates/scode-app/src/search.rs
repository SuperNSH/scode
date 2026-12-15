//! Find/replace in a document, workspace + structural search,
//! quick open and the command palette.

use crate::App;
use crate::project::doc_locked;
use crate::state::AppState;
use crate::types::{DocHandle, FindCase, FindMatch, FindQuery, ProjectHandle, ReplaceScope};
use scode_proto::{ErrorCode, LineColRange, ScodeError, ScodeResult, TextEdit, Utf16Range};
use scode_search::{
    CancelToken, CollectSink, FileMatch, PaletteMatcher, SearchReport, StructuralMatch,
    StructuralQuery, StructuralSink, TextQuery, search_slice_compiled, search_structural,
    search_text,
};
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

struct CollectStructural {
    matches: Vec<StructuralMatch>,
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

fn find_locked(state: &AppState, doc: DocHandle, q: &FindQuery) -> ScodeResult<Vec<FindMatch>> {
    let entry = state
        .docs
        .get(&doc)
        .ok_or_else(|| ScodeError::new(ErrorCode::NotFound, "document not found"))?;
    let re = build_regex(q)?;
    let text = entry.shadow.text();
    let mut out = Vec::new();
    for cap in re.captures_iter(&text) {
        if out.len() >= MAX_FIND_MATCHES {
            break;
        }
        let m = match cap.get(0) {
            Some(m) => m,
            None => continue,
        };
        let s_byte = u32::try_from(m.start()).unwrap_or(u32::MAX);
        let e_byte = u32::try_from(m.end()).unwrap_or(u32::MAX);
        out.push(FindMatch {
            range: Utf16Range {
                start: entry.shadow.byte_to_utf16(s_byte)?,
                end: entry.shadow.byte_to_utf16(e_byte)?,
            },
            line_col: LineColRange {
                start: entry.shadow.byte_to_line_col(s_byte)?,
                end: entry.shadow.byte_to_line_col(e_byte)?,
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
        let state = self.state.lock();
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
        let text = entry.shadow.text();
        let mut edits: Vec<TextEdit> = Vec::new();
        for (count, cap) in re.captures_iter(&text).enumerate() {
            if count >= MAX_FIND_MATCHES {
                break;
            }
            let m = match cap.get(0) {
                Some(m) => m,
                None => continue,
            };
            let s_byte = u32::try_from(m.start())
                .map_err(|_| ScodeError::new(ErrorCode::Parse, "match offset overflow"))?;
            let e_byte = u32::try_from(m.end())
                .map_err(|_| ScodeError::new(ErrorCode::Parse, "match offset overflow"))?;
            let s16 = entry.shadow.byte_to_utf16(s_byte)?;
            let e16 = entry.shadow.byte_to_utf16(e_byte)?;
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
        crate::project::apply_edits_locked(
            &mut state,
            doc,
            &edits,
            crate::types::EditOrigin::Replace,
        )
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
        let (index, root, dirty) = {
            let state = self.state.lock();
            let proj = state
                .projects
                .get(&p)
                .ok_or_else(|| ScodeError::new(ErrorCode::NotFound, "project not found"))?;
            let mut dirty: Vec<(PathBuf, String)> = state
                .docs
                .values()
                .filter(|d| d.project == p && d.shadow.is_dirty())
                .map(|d| (d.path.clone(), d.shadow.text()))
                .collect();
            dirty.sort_by(|a, b| a.0.cmp(&b.0));
            (proj.index.clone(), proj.root.clone(), dirty)
        };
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
        // W15 M7: clone the Arc index + registry, drop the
        // lock, then scan (see `search_workspace`).
        let (index, root, registry) = {
            let state = self.state.lock();
            let proj = state
                .projects
                .get(&p)
                .ok_or_else(|| ScodeError::new(ErrorCode::NotFound, "project not found"))?;
            (
                proj.index.clone(),
                proj.root.clone(),
                state.registry.clone(),
            )
        };
        let mut sink = CollectStructural {
            matches: Vec::new(),
        };
        let report = match index.as_deref() {
            Some(idx) => search_structural(Some(idx), &root, &registry, q, &mut sink, &cancel, 0)?,
            None => search_structural(None, &root, &registry, q, &mut sink, &cancel, 0)?,
        };
        // W16-L4: same close-during-scan recheck as text search.
        {
            let state = self.state.lock();
            if !state.projects.contains_key(&p) {
                return Err(ScodeError::new(ErrorCode::NotFound, "project not found"));
            }
        }
        Ok(StructuralSearchOutcome {
            report,
            matches: sink.matches,
        })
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
