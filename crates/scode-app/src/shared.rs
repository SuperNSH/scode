use crate::lsp_forward_delta;
use crate::state::AppState;
use crate::types::DocHandle;
use scode_proto::{
    ByteChange, ChangeOrigin, DocDelta, EditBatch, EditList, ErrorCode, Revision, ScodeError,
    ScodeResult, TextEdit, TextSnapshot,
};
use std::sync::Arc;

#[derive(Clone)]
enum Seg {
    Orig {
        start: u32,
        end: u32,
    },
    Ins {
        text: Arc<str>,
        start: u32,
        end: u32,
    },
}

fn seg_len(seg: &Seg) -> u32 {
    match *seg {
        Seg::Orig { start, end } | Seg::Ins { start, end, .. } => end.saturating_sub(start),
    }
}

fn split_segments_at(segments: &mut Vec<Seg>, at: u32) -> usize {
    let mut pos = 0u32;
    for index in 0..segments.len() {
        let len = seg_len(&segments[index]);
        if at == pos {
            return index;
        }
        if at > pos && at < pos.saturating_add(len) {
            let offset = at - pos;
            let (left, right) = match segments[index].clone() {
                Seg::Orig { start, end } => (
                    Seg::Orig {
                        start,
                        end: start + offset,
                    },
                    Seg::Orig {
                        start: start + offset,
                        end,
                    },
                ),
                Seg::Ins { text, start, end } => (
                    Seg::Ins {
                        text: Arc::clone(&text),
                        start,
                        end: start + offset,
                    },
                    Seg::Ins {
                        text,
                        start: start + offset,
                        end,
                    },
                ),
            };
            segments[index] = left;
            segments.insert(index + 1, right);
            return index + 1;
        }
        pos = pos.saturating_add(len);
    }
    segments.len()
}

fn apply_change_to_segments(segments: &mut Vec<Seg>, change: &ByteChange) -> ScodeResult<()> {
    change.validate()?;
    let evolving_len: u32 = segments.iter().map(seg_len).sum();
    if change.end_byte_exclusive > evolving_len {
        return Err(ScodeError::new(
            ErrorCode::Parse,
            format!(
                "batch change end {} exceeds evolving length {evolving_len}",
                change.end_byte_exclusive
            ),
        ));
    }
    let start_index = split_segments_at(segments, change.start_byte);
    let end_index = split_segments_at(segments, change.end_byte_exclusive);
    segments.drain(start_index..end_index);
    if !change.inserted.is_empty() {
        let inserted_len = u32::try_from(change.inserted.len()).unwrap_or(u32::MAX);
        segments.insert(
            start_index,
            Seg::Ins {
                text: Arc::from(&*change.inserted),
                start: 0,
                end: inserted_len,
            },
        );
    }
    Ok(())
}

#[derive(Clone)]
struct NetEdit {
    start_byte: u32,
    end_byte: u32,
    new_text: Arc<str>,
}

fn net_edits_from_segments(segments: &[Seg], original_len: u32) -> Vec<NetEdit> {
    let mut edits = Vec::new();
    let mut cursor = 0u32;
    let mut pending = String::new();
    let mut has_pending = false;
    for segment in segments {
        match segment {
            Seg::Ins { text, start, end } => {
                has_pending = true;
                pending.push_str(&text[*start as usize..*end as usize]);
            }
            Seg::Orig { start, end } => {
                if *start > cursor || has_pending {
                    let gap_end = (*start).max(cursor);
                    if gap_end > cursor || has_pending {
                        edits.push(NetEdit {
                            start_byte: cursor,
                            end_byte: gap_end,
                            new_text: Arc::from(std::mem::take(&mut pending)),
                        });
                    }
                    has_pending = false;
                }
                cursor = *end;
            }
        }
    }
    if cursor < original_len || has_pending {
        edits.push(NetEdit {
            start_byte: cursor,
            end_byte: original_len,
            new_text: Arc::from(std::mem::take(&mut pending)),
        });
    }
    edits
}

fn advance_point(point: (usize, usize), inserted: &str) -> (usize, usize) {
    let mut current = point;
    for ch in inserted.chars() {
        if ch == '\n' {
            current.0 += 1;
            current.1 = 0;
        } else {
            current.1 += ch.len_utf8();
        }
    }
    current
}

fn syntax_input_edits(
    base: &TextSnapshot,
    edits: &[NetEdit],
) -> ScodeResult<Vec<scode_syntax::InputEdit>> {
    let blank = scode_syntax::input_edit("", scode_proto::ByteRange { start: 0, end: 0 }, "")?;
    let mut out = Vec::with_capacity(edits.len());
    let mut byte_shift: i64 = 0;
    let mut prev_inserted_end: Option<(usize, usize)> = None;
    let mut prev_base_end: Option<(usize, usize)> = None;
    for edit in edits {
        if edit.start_byte == edit.end_byte && edit.new_text.is_empty() {
            continue;
        }
        let base_start = base.line_col_byte(edit.start_byte)?;
        let base_end = base.line_col_byte(edit.end_byte)?;
        let base_start_pt = (base_start.line as usize, base_start.column_byte as usize);
        let base_end_pt = (base_end.line as usize, base_end.column_byte as usize);
        let start_pt = match (prev_inserted_end, prev_base_end) {
            (Some((erow, ecol)), Some((prow, pcol))) => {
                if base_start_pt.0 > prow {
                    (erow + (base_start_pt.0 - prow), base_start_pt.1)
                } else {
                    (erow, ecol + base_start_pt.1.saturating_sub(pcol))
                }
            }
            _ => base_start_pt,
        };
        let old_end_pt = if base_end_pt.0 > base_start_pt.0 {
            (
                start_pt.0 + (base_end_pt.0 - base_start_pt.0),
                base_end_pt.1,
            )
        } else {
            (
                start_pt.0,
                start_pt.1 + base_end_pt.1.saturating_sub(base_start_pt.1),
            )
        };
        let new_end_pt = advance_point(start_pt, &edit.new_text);
        let seq_start = i64::from(edit.start_byte) + byte_shift;
        let seq_old_end = i64::from(edit.end_byte) + byte_shift;
        let seq_start_u = u32::try_from(seq_start)
            .map_err(|_| ScodeError::new(ErrorCode::Parse, "syntax edit offset overflow"))?;
        let seq_old_end_u = u32::try_from(seq_old_end)
            .map_err(|_| ScodeError::new(ErrorCode::Parse, "syntax edit offset overflow"))?;
        let seq_new_end_u = seq_start_u
            .checked_add(u32::try_from(edit.new_text.len()).unwrap_or(u32::MAX))
            .ok_or_else(|| ScodeError::new(ErrorCode::Parse, "syntax edit offset overflow"))?;
        let mut ie = blank;
        ie.start_byte = seq_start_u as usize;
        ie.old_end_byte = seq_old_end_u as usize;
        ie.new_end_byte = seq_new_end_u as usize;
        ie.start_position.row = start_pt.0;
        ie.start_position.column = start_pt.1;
        ie.old_end_position.row = old_end_pt.0;
        ie.old_end_position.column = old_end_pt.1;
        ie.new_end_position.row = new_end_pt.0;
        ie.new_end_position.column = new_end_pt.1;
        out.push(ie);
        prev_inserted_end = Some(new_end_pt);
        prev_base_end = Some(base_end_pt);
        byte_shift += i64::try_from(edit.new_text.len()).unwrap_or(i64::MAX)
            - i64::from(edit.end_byte - edit.start_byte);
    }
    Ok(out)
}

fn delta_from_net(
    doc_id: scode_proto::DocId,
    from_rev: u64,
    to_rev: u64,
    origin: ChangeOrigin,
    base: &TextSnapshot,
    edits: &[NetEdit],
) -> ScodeResult<DocDelta> {
    let mut list = EditList::new();
    let mut full: i64 = i64::from(base.len_utf16());
    for edit in edits {
        if edit.start_byte == edit.end_byte && edit.new_text.is_empty() {
            continue;
        }
        let start16 = base.byte_to_utf16(edit.start_byte)?;
        let end16 = base.byte_to_utf16(edit.end_byte)?;
        let text_edit = TextEdit {
            start_utf16: start16,
            end_utf16: end16,
            new_text: Arc::clone(&edit.new_text),
        };
        full += i64::from(text_edit.new_len_utf16()) - i64::from(end16 - start16);
        list.push(text_edit);
    }
    let full_len = u32::try_from(full.max(0)).unwrap_or(u32::MAX);
    Ok(DocDelta::new(
        doc_id,
        Revision(from_rev),
        Revision(to_rev),
        origin,
        list,
        full_len,
    ))
}

struct ComposedWindow {
    net: Vec<NetEdit>,
    to_rev: u64,
    applied: usize,
    requeue: Vec<EditBatch>,
    gap: bool,
}

fn compose_window(
    window: Vec<EditBatch>,
    source_id: u64,
    start_rev: u64,
    drain_rev: u64,
    original_len: u32,
) -> ComposedWindow {
    let mut segments = if original_len == 0 {
        Vec::new()
    } else {
        vec![Seg::Orig {
            start: 0,
            end: original_len,
        }]
    };
    let mut expected = start_rev;
    let mut applied = 0usize;
    let mut requeue = Vec::new();
    let mut gap = false;
    for batch in window {
        if gap {
            if batch.new_revision > drain_rev {
                requeue.push(batch);
            }
            continue;
        }
        if batch.new_revision <= start_rev {
            continue;
        }
        if batch.new_revision > drain_rev {
            requeue.push(batch);
            continue;
        }
        if batch.document_id != source_id || batch.base_revision != expected {
            gap = true;
            continue;
        }
        let mut failed = false;
        for change in &batch.changes {
            if apply_change_to_segments(&mut segments, change).is_err() {
                failed = true;
                break;
            }
        }
        if failed {
            gap = true;
            continue;
        }
        expected = batch.new_revision;
        applied += 1;
    }
    let net = if gap {
        Vec::new()
    } else {
        net_edits_from_segments(&segments, original_len)
    };
    ComposedWindow {
        net,
        to_rev: expected,
        applied,
        requeue,
        gap,
    }
}

fn requeue_front(state: &AppState, doc: DocHandle, batches: Vec<EditBatch>) {
    if batches.is_empty() {
        return;
    }
    let Some(entry) = state.docs.get(&doc) else {
        return;
    };
    let Some(shared) = entry.doc.as_shared() else {
        return;
    };
    let mut guard = shared
        .pending
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    for batch in batches.into_iter().rev() {
        guard.push_front(batch);
    }
}

pub(crate) fn resync_shared_locked(state: &mut AppState, doc: DocHandle) {
    let registry = state.registry.clone();
    let (project, doc_id, path, lang, lang_id, snapshot) = {
        let Some(entry) = state.docs.get(&doc) else {
            return;
        };
        let Some(shared) = entry.doc.as_shared() else {
            return;
        };
        (
            entry.project,
            entry.doc_id,
            entry.path.clone(),
            entry.language_name.clone(),
            entry.syntax_language_id,
            shared.source.snapshot(),
        )
    };
    eprintln!(
        "scode-app: shared document {doc:?} revision gap; resyncing from snapshot revision {}",
        snapshot.revision()
    );
    {
        let Some(entry) = state.docs.get_mut(&doc) else {
            return;
        };
        entry.syntax = lang_id
            .and_then(|id| scode_syntax::Document::open(&registry, id, snapshot.text()).ok());
        entry.syntax_stale = false;
        entry.file_state.type_edit();
        if let Some(shared) = entry.doc.as_shared_mut() {
            {
                let mut guard = shared
                    .pending
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                guard.clear();
            }
            shared.last_seen = snapshot.revision().as_u64();
            shared.base_snapshot = Some(snapshot.clone());
        }
    }
    if let Some(client) = state.live_client(project)
        && let Some(lang_name) = &lang
    {
        let uri = scode_lsp::features::path_to_file_uri(&path);
        let _ = client.close_document(doc_id);
        let _ = client.open_document(doc_id, &uri, lang_name, snapshot.text());
        let realign = DocDelta::new(
            doc_id,
            Revision::ZERO,
            snapshot.revision(),
            ChangeOrigin::Resync,
            EditList::new(),
            snapshot.len_utf16(),
        );
        let _ = client.did_change(&realign);
    }
}

pub(crate) fn drain_all_shared_locked(state: &mut AppState) {
    let handles: Vec<DocHandle> = state
        .docs
        .values()
        .filter(|d| d.doc.is_shared())
        .map(|d| d.handle)
        .collect();
    for handle in handles {
        drain_shared_doc_locked(state, handle);
    }
}

pub(crate) fn drain_shared_doc_locked(state: &mut AppState, doc: DocHandle) {
    for _ in 0..8 {
        enum Step {
            Done,
            Resync,
            Process {
                window: Vec<EditBatch>,
                drain_snapshot: TextSnapshot,
                base_snapshot: TextSnapshot,
                source_id: u64,
                start_rev: u64,
                drain_rev: u64,
                _project: crate::types::ProjectHandle,
                doc_id: scode_proto::DocId,
                has_syntax: bool,
            },
        }
        let step = {
            let Some(entry) = state.docs.get_mut(&doc) else {
                return;
            };
            let Some(shared) = entry.doc.as_shared() else {
                return;
            };
            let drain_snapshot = entry.doc.snapshot();
            let drain_rev = drain_snapshot.revision().as_u64();
            let start_rev = shared.last_seen;
            let window: Vec<EditBatch> = {
                let mut guard = shared
                    .pending
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                guard.drain(..).collect()
            };
            if window.is_empty() {
                if start_rev == drain_rev && shared.base_snapshot.is_some() {
                    Step::Done
                } else {
                    Step::Resync
                }
            } else {
                match &shared.base_snapshot {
                    Some(base) if base.revision().as_u64() == start_rev => Step::Process {
                        window,
                        drain_snapshot,
                        base_snapshot: base.clone(),
                        source_id: shared.source.id(),
                        start_rev,
                        drain_rev,
                        _project: entry.project,
                        doc_id: entry.doc_id,
                        has_syntax: entry.syntax.is_some(),
                    },
                    _ => Step::Resync,
                }
            }
        };
        match step {
            Step::Done => return,
            Step::Resync => {
                resync_shared_locked(state, doc);
                return;
            }
            Step::Process {
                window,
                drain_snapshot,
                base_snapshot,
                source_id,
                start_rev,
                drain_rev,
                _project,
                doc_id,
                has_syntax,
            } => {
                let original_len = u32::try_from(base_snapshot.len_utf8()).unwrap_or(u32::MAX);
                let composed =
                    compose_window(window, source_id, start_rev, drain_rev, original_len);
                requeue_front(state, doc, composed.requeue);
                if composed.gap {
                    resync_shared_locked(state, doc);
                    continue;
                }
                if composed.applied == 0 {
                    return;
                }
                let delta = match delta_from_net(
                    doc_id,
                    start_rev,
                    composed.to_rev,
                    ChangeOrigin::UserTyping,
                    &base_snapshot,
                    &composed.net,
                ) {
                    Ok(delta) => delta,
                    Err(_) => {
                        resync_shared_locked(state, doc);
                        continue;
                    }
                };
                let syntax_edits = if has_syntax {
                    match syntax_input_edits(&base_snapshot, &composed.net) {
                        Ok(edits) => edits,
                        Err(_) => {
                            resync_shared_locked(state, doc);
                            continue;
                        }
                    }
                } else {
                    Vec::new()
                };
                {
                    let Some(entry) = state.docs.get_mut(&doc) else {
                        return;
                    };
                    if has_syntax && let Some(syntax) = &mut entry.syntax {
                        syntax.edited(&syntax_edits);
                    }
                    for _ in 0..composed.applied {
                        entry.file_state.type_edit();
                    }
                    entry.syntax_stale = true;
                    if let Some(shared) = entry.doc.as_shared_mut() {
                        shared.last_seen = composed.to_rev;
                        shared.base_snapshot =
                            if drain_snapshot.revision().as_u64() == composed.to_rev {
                                Some(drain_snapshot.clone())
                            } else {
                                None
                            };
                    }
                }
                if let Some(entry_ref) = state.docs.get(&doc) {
                    lsp_forward_delta(state, entry_ref, &delta);
                }
            }
        }
    }
}

pub(crate) fn apply_edits_shared_locked(
    state: &mut AppState,
    doc: DocHandle,
    edits: &[TextEdit],
    _origin: crate::types::EditOrigin,
) -> ScodeResult<Vec<TextEdit>> {
    let (source, sink, pre, doc_id, has_syntax) = {
        let entry = state
            .docs
            .get(&doc)
            .ok_or_else(|| ScodeError::new(ErrorCode::NotFound, "document not found"))?;
        let shared = entry
            .doc
            .as_shared()
            .ok_or_else(|| ScodeError::new(ErrorCode::Conflict, "document is not editor-shared"))?;
        (
            Arc::clone(&shared.source),
            Arc::clone(&shared.sink),
            shared.source.snapshot(),
            entry.doc_id,
            entry.syntax.is_some(),
        )
    };
    let mut net: Vec<NetEdit> = Vec::new();
    let mut applied_internal: Vec<TextEdit> = Vec::new();
    let mut prev_end = 0u32;
    for edit in edits {
        if edit.start_utf16 > edit.end_utf16 {
            return Err(ScodeError::invalid_range(format!(
                "edit start {} > end {}",
                edit.start_utf16, edit.end_utf16
            )));
        }
        if edit.start_utf16 < prev_end {
            return Err(ScodeError::invalid_range(
                "apply_edits edits must be ascending and non-overlapping",
            ));
        }
        prev_end = edit.end_utf16;
        let start_byte = pre.utf16_to_byte(edit.start_utf16)?;
        let end_byte = pre.utf16_to_byte(edit.end_utf16)?;
        if !edit.is_noop() {
            net.push(NetEdit {
                start_byte,
                end_byte,
                new_text: Arc::clone(&edit.new_text),
            });
            applied_internal.push(edit.clone());
        }
    }
    if net.is_empty() {
        return Ok(applied_internal);
    }
    let base_rev = pre.revision().as_u64();
    let new_rev = base_rev.saturating_add(1);
    let delta = delta_from_net(
        doc_id,
        base_rev,
        new_rev,
        ChangeOrigin::Programmatic,
        &pre,
        &net,
    )?;
    let syntax_edits = if has_syntax {
        syntax_input_edits(&pre, &net)?
    } else {
        Vec::new()
    };
    let mut shift: i64 = 0;
    let mut changes: Vec<ByteChange> = Vec::with_capacity(net.len());
    for edit in &net {
        let seq_start = i64::from(edit.start_byte) + shift;
        let seq_end = i64::from(edit.end_byte) + shift;
        changes.push(ByteChange {
            start_byte: u32::try_from(seq_start).unwrap_or(u32::MAX),
            end_byte_exclusive: u32::try_from(seq_end).unwrap_or(u32::MAX),
            inserted: Box::from(&*edit.new_text),
        });
        shift += i64::try_from(edit.new_text.len()).unwrap_or(i64::MAX)
            - i64::from(edit.end_byte - edit.start_byte);
    }
    let batch = EditBatch {
        document_id: source.id(),
        base_revision: base_rev,
        new_revision: new_rev,
        changes: changes.into_iter().collect(),
    };
    {
        let mut guard = sink.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        guard.edit(batch)?;
    }
    {
        let entry = state
            .docs
            .get_mut(&doc)
            .ok_or_else(|| ScodeError::new(ErrorCode::NotFound, "document not found"))?;
        if has_syntax && let Some(syntax) = &mut entry.syntax {
            syntax.edited(&syntax_edits);
        }
        entry.file_state.type_edit();
        entry.syntax_stale = true;
        if let Some(shared) = entry.doc.as_shared_mut() {
            let post = shared.source.snapshot();
            shared.last_seen = new_rev;
            shared.base_snapshot = if post.revision().as_u64() == new_rev {
                Some(post)
            } else {
                None
            };
        }
    }
    if let Some(entry_ref) = state.docs.get(&doc) {
        lsp_forward_delta(state, entry_ref, &delta);
    }
    Ok(applied_internal)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::ShadowFakeDocument;
    use crate::types::TrustDecision;
    use crate::{App, AppConfig};
    use scode_proto::DocId;
    use std::path::PathBuf;
    use std::time::Duration;

    fn unit_tmp(label: &str) -> PathBuf {
        let base = std::env::var_os("TMPDIR")
            .map(PathBuf::from)
            .filter(|p| !p.as_os_str().is_empty())
            .or_else(|| {
                std::env::var_os("HOME")
                    .map(|h| PathBuf::from(h).join("cache/tmp"))
                    .filter(|p| !p.as_os_str().is_empty())
            })
            .unwrap_or_else(|| PathBuf::from("target/w43-unit"));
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
    fn revision_gap_resyncs_from_snapshot() {
        let dir = unit_tmp("w43-gap");
        let root = dir.join("proj");
        let path = root.join("a.txt");
        std::fs::write(&path, "hello\n").expect("unit file");
        let app = App::new(AppConfig::with_storage_root(dir.join("storage"))).expect("unit app");
        let project = app
            .open_project(&root, TrustDecision::Untrusted)
            .expect("unit project");
        let fake = ShadowFakeDocument::new(DocId::new(97), "hello\n");
        let source: Arc<dyn scode_proto::DocumentSource> = Arc::new(fake.clone());
        let sink: crate::SharedSink = Arc::new(std::sync::Mutex::new(fake.clone()));
        let doc = app
            .open_document_shared(
                project,
                &path,
                &crate::types::OpenOpts::default(),
                source,
                sink,
            )
            .expect("open shared");
        fake.insert_utf16(0, "X").expect("first insert");
        {
            let mut state = app.state.lock();
            let entry = state.docs.get_mut(&doc).expect("unit entry");
            let shared = entry.doc.as_shared().expect("shared entry");
            shared
                .pending
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .clear();
        }
        fake.insert_utf16(1, "Y").expect("second insert");
        let _ = app.poll_events(Duration::ZERO);
        assert_eq!(app.document_text(doc).expect("text"), fake.text());
        assert_eq!(fake.text(), "XYhello\n");
        assert_eq!(app.document(doc).expect("info").revision, Revision(2));
        fake.insert_utf16(0, "Z").expect("third insert");
        let _ = app.poll_events(Duration::ZERO);
        assert_eq!(app.document_text(doc).expect("text"), "ZXYhello\n");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
