//! 75 ms coalescing of raw index events into UI batches (PRD 090 §3):
//! create+delete in one window drops out, delete+create of the same path
//! becomes `Modified`, a rename of a just-created path stays `Created`.
//!
//! Tombstone-slot implementation (W9 HIGH-2, ported from the
//! workspace coalescer): slots are never removed or rebuilt during
//! a batch, so adversarial bursts (create+delete-all) stay linear
//! instead of the previous quadratic `find`+`remove` per event
//! (measured 6.31 s vs 4.68 ms on an identical 20k-event burst).
//! Semantics are aligned with `scode-workspace`: rename chains
//! collapse to the first source, Modified after Removed stays
//! Removed, Removed at a rename source is already implied by the
//! rename, Renamed-then-Removed(dest) nets to Removed(src), a
//! file created at a rename source is kept, rename-back chains
//! become Modified (never `Renamed(x->x)`), and a rename
//! overwriting a pending destination assimilates that slot
//! (W9 MEDIUM-1 fixes, shared with the workspace coalescer).

use crate::{IndexEvent, IndexEventKind};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

/// Tombstone-slot coalescer state (see module docs).
struct Coalescer {
    slots: Vec<Option<IndexEvent>>,
    index: HashMap<PathBuf, usize>,
    destroyed: HashSet<PathBuf>,
    rescans: HashSet<PathBuf>,
}

impl Coalescer {
    fn new() -> Self {
        Self {
            slots: Vec::new(),
            index: HashMap::new(),
            destroyed: HashSet::new(),
            rescans: HashSet::new(),
        }
    }

    fn get(&self, path: &Path) -> Option<usize> {
        self.index.get(path).copied()
    }

    fn slot_kind(&self, idx: usize) -> Option<IndexEventKind> {
        self.slots.get(idx).and_then(|s| s.as_ref()).map(|e| e.kind)
    }

    fn push_event(&mut self, event: IndexEvent) -> usize {
        let idx = self.slots.len();
        self.index.insert(event.path.clone(), idx);
        if let Some(old) = &event.old_path {
            self.index.insert(old.clone(), idx);
        }
        self.slots.push(Some(event));
        idx
    }

    fn clear_keys(&mut self, idx: usize, event: &IndexEvent) {
        if self.index.get(&event.path) == Some(&idx) {
            self.index.remove(&event.path);
        }
        if let Some(old) = &event.old_path
            && self.index.get(old) == Some(&idx)
        {
            self.index.remove(old);
        }
    }

    fn replace(&mut self, idx: usize, event: IndexEvent) {
        if let Some(old) = self.slots[idx].clone() {
            self.clear_keys(idx, &old);
        }
        self.index.insert(event.path.clone(), idx);
        if let Some(old) = &event.old_path {
            self.index.insert(old.clone(), idx);
        }
        self.slots[idx] = Some(event);
    }

    fn tombstone(&mut self, idx: usize) {
        if let Some(old) = self.slots[idx].take() {
            self.clear_keys(idx, &old);
        }
    }

    fn repath(&mut self, idx: usize, new_path: PathBuf) {
        if let Some(slot) = self.slots[idx].as_mut() {
            if self.index.get(&slot.path) == Some(&idx) {
                self.index.remove(&slot.path);
            }
            slot.path = new_path.clone();
            self.index.insert(new_path, idx);
        }
    }

    /// Assimilates a pending event at `dest` before a rename
    /// overwrites it (mirrors the workspace coalescer).
    fn assimilate_dest(&mut self, dest: &Path, exempt: Option<usize>) {
        let Some(idx) = self.get(dest) else { return };
        if Some(idx) == exempt {
            return;
        }
        let Some(slot) = self.slots[idx].clone() else {
            return;
        };
        match slot.kind {
            IndexEventKind::Renamed if slot.path == dest => {
                let origin = slot.old_path.clone().unwrap_or_else(|| slot.path.clone());
                self.destroyed.insert(dest.to_path_buf());
                self.replace(
                    idx,
                    IndexEvent {
                        kind: IndexEventKind::Removed,
                        path: origin,
                        old_path: None,
                    },
                );
            }
            IndexEventKind::Created => {
                self.tombstone(idx);
            }
            IndexEventKind::Modified | IndexEventKind::Removed => {
                self.destroyed.insert(dest.to_path_buf());
                self.tombstone(idx);
            }
            _ => {}
        }
    }
}

fn ev(kind: IndexEventKind, path: PathBuf, old_path: Option<PathBuf>) -> IndexEvent {
    IndexEvent {
        kind,
        path,
        old_path,
    }
}

/// Fold one raw batch according to the coalescing rules in the
/// module docs. Linear in the batch size (tombstone slots).
pub(crate) fn coalesce(events: Vec<IndexEvent>) -> Vec<IndexEvent> {
    let mut state = Coalescer::new();
    for event in events {
        match event.kind {
            IndexEventKind::Created => match state.get(&event.path) {
                Some(idx) => {
                    let is_rename_source = state.slot_kind(idx) == Some(IndexEventKind::Renamed)
                        && state.slots[idx]
                            .as_ref()
                            .is_some_and(|s| s.old_path.as_deref() == Some(event.path.as_path()));
                    if is_rename_source {
                        state.push_event(ev(IndexEventKind::Created, event.path.clone(), None));
                    } else if state.slot_kind(idx) == Some(IndexEventKind::Removed)
                        && let Some(slot) = state.slots[idx].as_mut()
                        && slot.path == event.path
                    {
                        slot.kind = IndexEventKind::Modified;
                    }
                }
                None => {
                    state.push_event(event);
                }
            },
            IndexEventKind::Modified => match state.get(&event.path) {
                Some(idx) => {
                    let recreated_at_old = state.slot_kind(idx) == Some(IndexEventKind::Renamed)
                        && state.slots[idx]
                            .as_ref()
                            .is_some_and(|s| s.old_path.as_deref() == Some(event.path.as_path()));
                    if recreated_at_old {
                        state.push_event(ev(IndexEventKind::Created, event.path.clone(), None));
                    }
                }
                None => {
                    state.push_event(event);
                }
            },
            IndexEventKind::Removed => match state.get(&event.path) {
                Some(idx) => match state.slot_kind(idx) {
                    Some(IndexEventKind::Created) => {
                        state.tombstone(idx);
                    }
                    Some(IndexEventKind::Modified) => {
                        if let Some(slot) = state.slots[idx].as_mut() {
                            slot.kind = IndexEventKind::Removed;
                            slot.old_path = None;
                        }
                    }
                    Some(IndexEventKind::Renamed) => {
                        let (at_dest, old_path) = match state.slots[idx].as_ref() {
                            Some(slot) => (
                                slot.path == event.path,
                                slot.old_path.clone().unwrap_or_else(|| slot.path.clone()),
                            ),
                            None => (false, event.path.clone()),
                        };
                        if at_dest {
                            state.replace(idx, ev(IndexEventKind::Removed, old_path, None));
                        }
                    }
                    _ => {}
                },
                None => {
                    state.push_event(event);
                }
            },
            IndexEventKind::Renamed => {
                let old = event.old_path.clone().unwrap_or_else(|| event.path.clone());
                let dest = event.path.clone();
                if old == dest {
                    if state.get(&dest).is_none() {
                        state.push_event(ev(IndexEventKind::Modified, dest, None));
                    }
                    continue;
                }
                let source_idx = state.get(&old);
                state.assimilate_dest(&dest, source_idx);
                let source_idx = state.get(&old);
                match source_idx {
                    None => {
                        state.push_event(event);
                    }
                    Some(idx) => {
                        let slot_desc = state.slots[idx].clone();
                        match slot_desc {
                            Some(slot)
                                if slot.kind == IndexEventKind::Created && slot.path == old =>
                            {
                                state.repath(idx, dest);
                            }
                            Some(slot)
                                if slot.kind == IndexEventKind::Renamed && slot.path == old =>
                            {
                                let src =
                                    slot.old_path.clone().unwrap_or_else(|| slot.path.clone());
                                let intermediate_destroyed = state.destroyed.remove(&old);
                                if src == dest {
                                    state.replace(idx, ev(IndexEventKind::Modified, dest, None));
                                } else {
                                    state.repath(idx, dest);
                                }
                                if intermediate_destroyed {
                                    state.push_event(ev(
                                        IndexEventKind::Removed,
                                        old.clone(),
                                        None,
                                    ));
                                }
                            }
                            Some(slot)
                                if slot.kind == IndexEventKind::Renamed
                                    && slot.old_path.as_deref() == Some(old.as_path()) =>
                            {
                                state.repath(idx, dest);
                            }
                            Some(_) => {
                                state.replace(idx, event);
                            }
                            None => {
                                state.push_event(event);
                            }
                        }
                    }
                }
            }
            IndexEventKind::Rescan => {
                if state.rescans.insert(event.path.clone()) {
                    // Rescan slots are not indexed: they must not
                    // shadow (or be shadowed by) path events.
                    state.slots.push(Some(event));
                }
            }
        }
    }
    state.slots.into_iter().flatten().collect()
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
    fn created_at_rename_source_is_kept() {
        let out = coalesce(vec![renamed("a", "b"), ev(IndexEventKind::Created, "a")]);
        assert_eq!(
            out,
            vec![renamed("a", "b"), ev(IndexEventKind::Created, "a")]
        );
    }

    #[test]
    fn rename_back_is_modified_not_self_rename_w9h2() {
        let out = coalesce(vec![renamed("a", "b"), renamed("b", "a")]);
        assert_eq!(out, vec![ev(IndexEventKind::Modified, "a")]);
    }

    #[test]
    fn rename_overwrite_pending_destination_keeps_source_removed_w9h2() {
        let out = coalesce(vec![renamed("x", "b"), renamed("a", "b")]);
        assert_eq!(
            out,
            vec![ev(IndexEventKind::Removed, "x"), renamed("a", "b")]
        );
    }

    #[test]
    fn create_delete_burst_is_linear_w9h2() {
        // W9 HIGH-2: 10k create+delete pairs must stay linear
        // (pre-fix linear `find`+`remove` measured seconds).
        let n = 10_000usize;
        let mut events = Vec::with_capacity(2 * n);
        for i in 0..n {
            events.push(ev(IndexEventKind::Created, &format!("f{i}")));
        }
        for i in 0..n {
            events.push(ev(IndexEventKind::Removed, &format!("f{i}")));
        }
        let start = std::time::Instant::now();
        let out = coalesce(events);
        let elapsed = start.elapsed();
        assert!(out.is_empty(), "create+delete pairs must drop out");
        assert!(
            elapsed < std::time::Duration::from_millis(250),
            "coalesce burst took {elapsed:?} (>250ms, quadratic)"
        );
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
