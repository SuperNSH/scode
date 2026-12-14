//! 75 ms coalescing of raw index events into UI batches (PRD 090 §3):
//! create+delete in one window drops out, delete+create of the same path
//! becomes `Modified`, a rename of a just-created path stays `Created`.

use crate::{IndexEvent, IndexEventKind};

/// Fold one raw batch according to the coalescing rules above,
/// aligned with the workspace coalescer (W7 L3): rename chains
/// collapse to the first source, Modified after Removed stays
/// Removed, Removed at a rename source is already implied by the
/// rename, and Renamed-then-Removed(dest) nets to Removed(src).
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
                } else if let Some(pos) = find(&out, &ev.path, IndexEventKind::Renamed) {
                    // Renamed(a->b) then Removed(b): the net effect
                    // is the source is gone; never emit both.
                    let old = out[pos].old_path.clone().unwrap_or_else(|| ev.path.clone());
                    out[pos] = IndexEvent {
                        kind: IndexEventKind::Removed,
                        path: old,
                        old_path: None,
                    };
                } else if find(&out, &ev.path, IndexEventKind::Removed).is_none() {
                    out.push(ev);
                }
            }
            IndexEventKind::Modified => {
                let rename_from_here = out.iter().position(|e| {
                    e.kind == IndexEventKind::Renamed
                        && e.old_path.as_deref() == Some(ev.path.as_path())
                });
                if rename_from_here.is_some() {
                    // A new file appeared at the rename source.
                    out.push(IndexEvent {
                        kind: IndexEventKind::Created,
                        path: ev.path.clone(),
                        old_path: None,
                    });
                    continue;
                }
                let existing = out.iter().any(|e| {
                    e.path == ev.path
                        && matches!(
                            e.kind,
                            IndexEventKind::Created
                                | IndexEventKind::Modified
                                | IndexEventKind::Renamed
                                | IndexEventKind::Removed
                        )
                });
                if !existing {
                    out.push(ev);
                }
            }
            IndexEventKind::Renamed => {
                let old = ev.old_path.clone().unwrap_or_else(|| ev.path.clone());
                let at_new = find(&out, &ev.path, IndexEventKind::Renamed);
                let at_old = find(&out, &old, IndexEventKind::Renamed);
                if let Some(pos) = at_old {
                    // rename chain a->b->c collapses to a->c.
                    out[pos].path.clone_from(&ev.path);
                    continue;
                }
                if let Some(pos) = find(&out, &old, IndexEventKind::Created) {
                    out[pos].path.clone_from(&ev.path);
                    out[pos].old_path = None;
                    continue;
                }
                if let Some(pos) = at_new {
                    // Destination already has a rename pending: the
                    // latest rename replaces it.
                    out[pos] = ev;
                    continue;
                }
                if find(&out, &ev.path, IndexEventKind::Removed).is_some()
                    || find(&out, &old, IndexEventKind::Removed).is_some()
                {
                    // A rename over/from a removed path supersedes the
                    // removal for the destination.
                    out.retain(|e| {
                        !(e.kind == IndexEventKind::Removed && (e.path == ev.path || e.path == old))
                    });
                }
                out.push(ev);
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

    fn renamed(old: &str, new: &str) -> IndexEvent {
        IndexEvent {
            kind: IndexEventKind::Renamed,
            path: PathBuf::from(new),
            old_path: Some(PathBuf::from(old)),
        }
    }

    #[test]
    fn modified_after_removed_stays_removed() {
        // L3: workspace coalescer drops Modified after Removed.
        let out = coalesce(vec![
            ev(IndexEventKind::Removed, "a"),
            ev(IndexEventKind::Modified, "a"),
        ]);
        assert_eq!(out, vec![ev(IndexEventKind::Removed, "a")]);
    }

    #[test]
    fn renamed_then_destination_removed_leaves_source_removed() {
        // L3: Renamed(a->b) then Removed(b) nets to Removed(a), no duplicates.
        let out = coalesce(vec![renamed("a", "b"), ev(IndexEventKind::Removed, "b")]);
        assert_eq!(out, vec![ev(IndexEventKind::Removed, "a")]);
    }

    #[test]
    fn rename_chain_collapses() {
        // L3: a->b->c collapses to a->c.
        let out = coalesce(vec![renamed("a", "b"), renamed("b", "c")]);
        assert_eq!(out, vec![renamed("a", "c")]);
    }

    #[test]
    fn modified_at_rename_source_is_created() {
        // L3: a new file at the rename source is Created, not Modified.
        let out = coalesce(vec![renamed("a", "b"), ev(IndexEventKind::Modified, "a")]);
        assert_eq!(
            out,
            vec![renamed("a", "b"), ev(IndexEventKind::Created, "a")]
        );
    }
}
