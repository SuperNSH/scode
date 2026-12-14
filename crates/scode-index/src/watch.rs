//! 75 ms coalescing of raw index events into UI batches (PRD 090 §3):
//! create+delete in one window drops out, delete+create of the same path
//! becomes `Modified`, a rename of a just-created path stays `Created`.

use crate::{IndexEvent, IndexEventKind};

/// Fold one raw batch according to the coalescing rules above.
pub(crate) fn coalesce(events: Vec<IndexEvent>) -> Vec<IndexEvent> {
    let mut out: Vec<IndexEvent> = Vec::with_capacity(events.len());
    for ev in events {
        match ev.kind {
            IndexEventKind::Created => {
                if let Some(pos) = find(&out, &ev.path, IndexEventKind::Removed) {
                    out[pos].kind = IndexEventKind::Modified;
                    out[pos].old_path = None;
                } else if find(&out, &ev.path, IndexEventKind::Created).is_none()
                    && find(&out, &ev.path, IndexEventKind::Renamed).is_none()
                {
                    out.push(ev);
                }
            }
            IndexEventKind::Removed => {
                if let Some(pos) = find(&out, &ev.path, IndexEventKind::Created) {
                    out.remove(pos);
                } else if let Some(pos) = find(&out, &ev.path, IndexEventKind::Modified) {
                    out[pos].kind = IndexEventKind::Removed;
                    out[pos].old_path = None;
                } else if find(&out, &ev.path, IndexEventKind::Removed).is_none() {
                    out.push(ev);
                }
            }
            IndexEventKind::Modified => {
                let existing = out.iter().any(|e| {
                    e.path == ev.path
                        && matches!(
                            e.kind,
                            IndexEventKind::Created
                                | IndexEventKind::Modified
                                | IndexEventKind::Renamed
                        )
                });
                if !existing {
                    out.push(ev);
                }
            }
            IndexEventKind::Renamed => {
                if let Some(old) = ev.old_path.clone()
                    && let Some(pos) = find(&out, &old, IndexEventKind::Created)
                {
                    out[pos].path.clone_from(&ev.path);
                    out[pos].old_path = None;
                } else if find(&out, &ev.path, IndexEventKind::Renamed).is_none() {
                    out.push(ev);
                }
            }
            IndexEventKind::Rescan => {
                if find(&out, &ev.path, IndexEventKind::Rescan).is_none() {
                    out.push(ev);
                }
            }
        }
    }
    out
}

fn find(events: &[IndexEvent], path: &std::path::Path, kind: IndexEventKind) -> Option<usize> {
    events
        .iter()
        .position(|e| e.path.as_path() == path && e.kind == kind)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::{Path, PathBuf};

    fn ev(kind: IndexEventKind, p: &str) -> IndexEvent {
        IndexEvent {
            kind,
            path: PathBuf::from(p),
            old_path: None,
        }
    }

    #[test]
    fn create_then_delete_drops() {
        let out = coalesce(vec![
            ev(IndexEventKind::Created, "a"),
            ev(IndexEventKind::Removed, "a"),
        ]);
        assert!(out.is_empty());
        let out = coalesce(vec![
            ev(IndexEventKind::Created, "a"),
            ev(IndexEventKind::Removed, "a"),
            ev(IndexEventKind::Created, "b"),
        ]);
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].path, Path::new("b"));
    }

    #[test]
    fn delete_then_create_is_modified() {
        let out = coalesce(vec![
            ev(IndexEventKind::Removed, "a"),
            ev(IndexEventKind::Created, "a"),
        ]);
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].kind, IndexEventKind::Modified);
    }

    #[test]
    fn rename_of_created_stays_created_and_plain_rename_kept() {
        let mut renamed = ev(IndexEventKind::Renamed, "b");
        renamed.old_path = Some(PathBuf::from("a"));
        let out = coalesce(vec![ev(IndexEventKind::Created, "a"), renamed]);
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].kind, IndexEventKind::Created);
        assert_eq!(out[0].path, Path::new("b"));

        let mut plain = ev(IndexEventKind::Renamed, "b");
        plain.old_path = Some(PathBuf::from("a"));
        let out = coalesce(vec![plain]);
        assert_eq!(out[0].kind, IndexEventKind::Renamed);
        assert_eq!(out[0].old_path, Some(PathBuf::from("a")));
    }
}
