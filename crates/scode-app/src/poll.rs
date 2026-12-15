//! `poll_events`: drains completed LSP requests (stale-checked),
//! queued lifecycle events, index readiness, watcher batches
//! (silent reload / conflict), diagnostics and LSP status.
//! One coalesced batch per call; never blocks past `timeout`.

use crate::state::{AppState, DocEntry, EncodingInfo};
use crate::types::{AppEvent, DocHandle, ProjectHandle};
use crate::{App, canon, lsp_forward_delta};
use scode_index::IndexEventKind;
use scode_proto::{ChangeOrigin, ErrorCode, ScodeError};
use scode_workspace::{ConflictView, FsEventKind, WatchEvent, decode, hash_bytes};
use std::time::{Duration, Instant};

fn doc_info_conflict(entry: &DocEntry) -> ConflictView {
    entry.file_state.conflict()
}

fn read_doc_bytes(state: &AppState, path: &std::path::Path) -> Option<Vec<u8>> {
    match state.fs.read(path, crate::project::MAX_DOC_BYTES) {
        Ok(b) => Some(b.as_slice().to_vec()),
        Err(_) => None,
    }
}

fn process_fs_event(
    state: &mut AppState,
    project: ProjectHandle,
    kind: FsEventKind,
    path: &std::path::Path,
    old_path: Option<&std::path::Path>,
    out: &mut Vec<AppEvent>,
) {
    let path_c = canon(path);
    // Rename: re-path an open doc at the old location.
    if kind == FsEventKind::Renamed {
        if let Some(old) = old_path {
            let old_c = canon(old);
            let doc = state
                .docs
                .values()
                .find(|d| d.project == project && d.path == old_c)
                .map(|d| d.handle);
            if let Some(doc) = doc {
                let (client, lang, text, rev, doc_id) = {
                    let e = state.docs.get(&doc).expect("doc present");
                    let client = state.projects.get(&project).and_then(|p| p.client.clone());
                    (
                        client,
                        e.language_name.clone(),
                        e.shadow.text(),
                        e.shadow.rev,
                        e.doc_id,
                    )
                };
                if let Some(e) = state.docs.get_mut(&doc) {
                    e.path = path_c.clone();
                    e.file_state.path = path_c.clone();
                }
                if let Some(client) = &client {
                    let old_uri = scode_lsp::features::path_to_file_uri(&old_c);
                    let new_uri = scode_lsp::features::path_to_file_uri(&path_c);
                    let notified = client.did_rename_files(&old_uri, &new_uri).unwrap_or(false);
                    if !notified && let Some(lang) = &lang {
                        let _ = client.close_document(doc_id);
                        let _ = client.open_document(doc_id, &new_uri, lang, &text);
                        let realign = scode_proto::DocDelta::new(
                            doc_id,
                            scode_proto::Revision::ZERO,
                            rev,
                            ChangeOrigin::Resync,
                            scode_proto::EditList::new(),
                            u32::try_from(text.encode_utf16().count()).unwrap_or(u32::MAX),
                        );
                        let _ = client.did_change(&realign);
                    }
                }
                out.push(AppEvent::FileChanged {
                    project,
                    path: path_c,
                });
                return;
            }
        }
        out.push(AppEvent::FileChanged {
            project,
            path: path_c,
        });
        return;
    }
    let doc = state
        .docs
        .values()
        .find(|d| d.project == project && d.path == path_c)
        .map(|d| d.handle);
    let Some(doc) = doc else {
        out.push(AppEvent::FileChanged {
            project,
            path: path_c,
        });
        return;
    };
    match kind {
        FsEventKind::Created | FsEventKind::Modified => {
            let Some(bytes) = read_doc_bytes(state, &path_c) else {
                // Vanished between event and read: treat as removed.
                if let Some(e) = state.docs.get_mut(&doc) {
                    e.file_state.deleted_on_disk();
                }
                out.push(AppEvent::Conflict {
                    doc,
                    view: ConflictView::DeletedOnDisk,
                });
                return;
            };
            let hash = hash_bytes(&bytes);
            let entry = state.docs.get(&doc).expect("doc present");
            if hash == entry.file_state.disk_hash {
                return; // our own write echo
            }
            let mtime = state.fs.metadata(&path_c).ok().and_then(|m| m.modified);
            if entry.shadow.is_dirty() {
                let e = state.docs.get_mut(&doc).expect("doc present");
                e.file_state.external_write_observed(hash, mtime);
                out.push(AppEvent::Conflict {
                    doc,
                    view: ConflictView::ChangedOnDisk,
                });
            } else {
                let decoded = decode(&bytes);
                let e = state.docs.get_mut(&doc).expect("doc present");
                e.encoding = EncodingInfo::from_decoded(&decoded);
                // W14 task 3: same incremental path as typing —
                // record the resync delta (a full replace) via
                // `edited()`; the next query reparses once.
                let pre_text = if e.syntax.is_some() {
                    e.shadow.text()
                } else {
                    String::new()
                };
                let delta = e.shadow.resync(&decoded.text, ChangeOrigin::ExternalReload);
                if e.syntax.is_some()
                    && let Ok(ies) =
                        crate::features::input_edits_for_delta(&pre_text, delta.edits_slice())
                    && let Some(syntax) = &mut e.syntax
                {
                    syntax.edited(&ies);
                }
                e.syntax_stale = true;
                e.file_state.external_write_observed(hash, mtime);
                e.shadow.mark_saved(e.shadow.rev);
                let rev = e.shadow.rev;
                let entry_ref = state.docs.get(&doc).expect("doc present");
                lsp_forward_delta(state, entry_ref, &delta);
                out.push(AppEvent::DocumentReloaded { doc, rev });
            }
        }
        FsEventKind::Removed => {
            let e = state.docs.get_mut(&doc).expect("doc present");
            e.file_state.deleted_on_disk();
            out.push(AppEvent::Conflict {
                doc,
                view: doc_info_conflict(e),
            });
        }
        FsEventKind::Renamed => unreachable!("handled above"),
    }
}

impl App {
    /// Polls all event sources for up to `timeout` and returns
    /// one coalesced batch. LSP results older than their
    /// document's current revision (or cancelled) surface as
    /// `StaleDropped`, never as completions.
    pub fn poll_events(&self, timeout: Duration) -> Vec<AppEvent> {
        let deadline = Instant::now() + timeout;
        loop {
            let mut out: Vec<AppEvent> = Vec::new();
            {
                let mut state = self.state.lock();
                // Queued lifecycle events (session, backups...).
                while let Some(ev) = state.events.pop_front() {
                    out.push(ev);
                }
                // Completed / stale LSP requests.
                let mut raw: Vec<crate::types::RawCompleted> = Vec::new();
                {
                    let mut q = self.hub.queue.lock().unwrap_or_else(|e| e.into_inner());
                    while let Some(item) = q.pop_front() {
                        raw.push(item);
                    }
                }
                for item in raw {
                    let req = item.request;
                    let cancelled = self.hub.is_cancelled(req);
                    let current_rev = state
                        .docs
                        .get(&item.doc)
                        .map(|e| e.shadow.rev)
                        .unwrap_or(item.rev);
                    let doc_gone = !state.docs.contains_key(&item.doc);
                    self.hub.forget(req);
                    if cancelled || doc_gone || current_rev != item.effective_rev {
                        out.push(AppEvent::StaleDropped {
                            request: req,
                            doc: item.doc,
                            rev: item.rev,
                            current_rev,
                        });
                    } else {
                        out.push(AppEvent::Completed(crate::types::Completed {
                            request: req,
                            doc: item.doc,
                            rev: item.rev,
                            result: item.result,
                        }));
                    }
                }
                // Per-project sources.
                let project_handles: Vec<ProjectHandle> = state.projects.keys().copied().collect();
                for handle in project_handles {
                    // Index readiness + watch batches.
                    let (stats_opt, watch_batch) = {
                        let proj = state.projects.get(&handle);
                        let stats = proj.and_then(|p| p.index.as_ref().map(|i| i.stats()));
                        let batch =
                            proj.and_then(|p| p.index_watch.as_ref().and_then(|w| w.try_recv()));
                        (stats, batch)
                    };
                    if let Some(stats) = stats_opt {
                        let root = state
                            .projects
                            .get(&handle)
                            .map(|p| p.root.clone())
                            .unwrap_or_default();
                        let mut emit_partial = false;
                        let mut emit_complete = false;
                        if let Some(proj) = state.projects.get_mut(&handle) {
                            if stats.files > 0 && !proj.index_partial_emitted {
                                proj.index_partial_emitted = true;
                                emit_partial = true;
                            }
                            if stats.complete && !proj.index_complete_emitted {
                                proj.index_complete_emitted = true;
                                emit_complete = true;
                            }
                        }
                        let engine = state
                            .projects
                            .get(&handle)
                            .map(|p| p.engine)
                            .unwrap_or(scode_index::EngineId::Ignore);
                        if emit_partial {
                            out.push(AppEvent::IndexReady {
                                project: handle,
                                root: root.clone(),
                                files: stats.files,
                                complete: stats.complete,
                                engine,
                            });
                        } else if emit_complete {
                            out.push(AppEvent::IndexReady {
                                project: handle,
                                root,
                                files: stats.files,
                                complete: true,
                                engine,
                            });
                        }
                    }
                    if let Some(batch) = watch_batch {
                        let root = state
                            .projects
                            .get(&handle)
                            .map(|p| p.root.clone())
                            .unwrap_or_default();
                        for ev in &batch {
                            if ev.kind == IndexEventKind::Rescan {
                                out.push(AppEvent::RescanNeeded {
                                    project: handle,
                                    root: root.clone(),
                                });
                            }
                        }
                    }
                    // Watcher batch (non-blocking poll).
                    let watch_ev = {
                        match state.projects.get_mut(&handle) {
                            Some(proj) => match &mut proj.watcher {
                                Some(w) => w.poll().ok().flatten(),
                                None => None,
                            },
                            None => None,
                        }
                    };
                    match watch_ev {
                        Some(WatchEvent::Batch(events)) => {
                            for ev in events {
                                process_fs_event(
                                    &mut state,
                                    handle,
                                    ev.kind,
                                    &ev.path,
                                    ev.old_path.as_deref(),
                                    &mut out,
                                );
                            }
                        }
                        Some(WatchEvent::RescanNeeded) => {
                            let root = state
                                .projects
                                .get(&handle)
                                .map(|p| p.root.clone())
                                .unwrap_or_default();
                            out.push(AppEvent::RescanNeeded {
                                project: handle,
                                root,
                            });
                        }
                        None => {}
                    }
                    // Diagnostics + LSP status diffs.
                    let client = state.projects.get(&handle).and_then(|p| p.client.clone());
                    if let Some(client) = &client {
                        let status = client.status();
                        let changed = match state.projects.get(&handle) {
                            Some(proj) => proj.last_status.as_ref() != Some(&status),
                            None => false,
                        };
                        if changed {
                            if let Some(proj) = state.projects.get_mut(&handle) {
                                proj.last_status = Some(status.clone());
                            }
                            out.push(AppEvent::LspStatus {
                                project: handle,
                                status,
                            });
                        }
                        let docs: Vec<DocHandle> = state
                            .docs
                            .values()
                            .filter(|d| d.project == handle)
                            .map(|d| d.handle)
                            .collect();
                        for doc in docs {
                            let uri = {
                                let e = state.docs.get(&doc).expect("doc present");
                                scode_lsp::features::path_to_file_uri(&e.path)
                            };
                            let diags = client.diagnostics(&uri);
                            let generation = client.diagnostics_generation(&uri);
                            // W14 task 2: emit on every arrival
                            // (generation moved), dedup only the
                            // `changed` flag (snapshot compare).
                            let mut emit: Option<bool> = None;
                            if let Some(e) = state.docs.get_mut(&doc)
                                && generation != e.last_diagnostics_generation
                            {
                                let changed = e.last_diagnostics != diags;
                                e.last_diagnostics = diags.clone();
                                e.last_diagnostics_generation = generation;
                                emit = Some(changed);
                            }
                            if let Some(changed) = emit {
                                out.push(AppEvent::DiagnosticsUpdated {
                                    doc,
                                    diagnostics: diags,
                                    changed,
                                    generation,
                                });
                            }
                        }
                    }
                }
            }
            if !out.is_empty() {
                return out;
            }
            let now = Instant::now();
            if now >= deadline {
                return out;
            }
            let remaining = deadline - now;
            std::thread::sleep(remaining.min(Duration::from_millis(3)));
        }
    }
}

// Silence unused-import warnings for helpers kept for parity.
#[allow(dead_code)]
fn _parity(_e: ErrorCode, _s: ScodeError) {}
