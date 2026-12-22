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
//! W12 MEDIUM-4: every rename destination is recorded as
//! potentially destroying a pre-existing file (unless created
//! in-batch); vacating it (chain, rename-back, delete) emits a
//! defensive Removed(dest), exact under both start states.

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

    /// W12 MEDIUM-4 (fuzz follow-up): symbolic existence repair
    /// (workspace twin has the full rationale). `raw_ops` holds
    /// (kind, path, old_path) triples captured before consuming
    /// the event vec; Rescan has no existence effect.
    fn repair_existence(&mut self, raw_ops: &[(IndexEventKind, PathBuf, Option<PathBuf>)]) {
        // Fast path: no Renamed in the batch => per-path merges
        // are already existence-exact (workspace twin rationale).
        if raw_ops
            .iter()
            .all(|(k, _, _)| *k != IndexEventKind::Renamed)
        {
            return;
        }
        fn apply<'a>(
            finals: &mut HashMap<&'a Path, bool>,
            renamed_out: &mut HashSet<&'a Path>,
            kind: IndexEventKind,
            path: &'a Path,
            old: Option<&'a Path>,
            modified_asserts: bool,
        ) {
            match kind {
                IndexEventKind::Created => {
                    renamed_out.remove(path);
                    finals.insert(path, true);
                }
                // Raw side: Modified is the identity on presence,
                // except at a rename source (renamed_out), where a
                // new file appeared at the vacated path. Output
                // side: Modified asserts presence (consumers
                // materialise it), so it is decisive-true there.
                IndexEventKind::Modified => {
                    if modified_asserts {
                        renamed_out.remove(path);
                        finals.insert(path, true);
                    } else if renamed_out.remove(path) {
                        finals.insert(path, true);
                    }
                }
                IndexEventKind::Removed => {
                    renamed_out.remove(path);
                    finals.insert(path, false);
                }
                IndexEventKind::Rescan => {}
                IndexEventKind::Renamed => {
                    if let Some(old) = old
                        && old != path
                    {
                        renamed_out.insert(old);
                        finals.insert(old, false);
                        renamed_out.remove(path);
                        finals.insert(path, true);
                    }
                }
            }
        }
        let mut corrections: Vec<(PathBuf, bool)> = Vec::new();
        {
            let mut raw_final: HashMap<&Path, bool> = HashMap::new();
            let mut raw_renamed_out: HashSet<&Path> = HashSet::new();
            for (kind, path, old) in raw_ops {
                apply(
                    &mut raw_final,
                    &mut raw_renamed_out,
                    *kind,
                    path,
                    old.as_deref(),
                    false,
                );
            }
            let mut out_final: HashMap<&Path, bool> = HashMap::new();
            let mut out_renamed_out: HashSet<&Path> = HashSet::new();
            for slot in self.slots.iter().flatten() {
                apply(
                    &mut out_final,
                    &mut out_renamed_out,
                    slot.kind,
                    &slot.path,
                    slot.old_path.as_deref(),
                    true,
                );
            }
            // Corrections: decisive-vs-decisive mismatches, plus
            // raw-present vs no output entry (a Created/Renamed-in
            // slot can be tombstoned by dest-alias fresh-pushes
            // during later merges, losing the path entirely).
            // Raw-absent vs no output entry needs none: validity
            // of the raw batch (creates of absent paths,
            // removes/renames of present ones) makes identity
            // exact there — e.g. create+delete pairs drop out.
            for (path, want) in &raw_final {
                let mismatched = match out_final.get(path) {
                    Some(got) => got != want,
                    None => *want,
                };
                if mismatched {
                    corrections.push((path.to_path_buf(), *want));
                }
            }
        }
        corrections.sort();
        for (path, present) in corrections {
            let kind = if present {
                IndexEventKind::Created
            } else {
                IndexEventKind::Removed
            };
            self.push_event(ev(kind, path, None));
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
    let raw_ops: Vec<(IndexEventKind, PathBuf, Option<PathBuf>)> = events
        .iter()
        .map(|e| (e.kind, e.path.clone(), e.old_path.clone()))
        .collect();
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
                        // W12 MEDIUM-4: a Created slot at a recorded
                        // rename destination still owes the defensive
                        // Removed(dest) for the destroyed original
                        // (workspace twin has the full rationale).
                        let was_destroyed = state.destroyed.remove(&event.path);
                        state.tombstone(idx);
                        if was_destroyed {
                            state.push_event(ev(IndexEventKind::Removed, event.path.clone(), None));
                        }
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
                            // W12 MEDIUM-4: defensive Removed(dest)
                            // for a pre-existing file the rename
                            // may have destroyed.
                            if state.destroyed.remove(&event.path) {
                                state.push_event(ev(
                                    IndexEventKind::Removed,
                                    event.path.clone(),
                                    None,
                                ));
                            }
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
                // W12 MEDIUM-4: record the destination as
                // potentially destroying a pre-existing file,
                // unless it was created in this batch (workspace
                // twin has the full rationale).
                let dest_created_in_batch = state
                    .get(&dest)
                    .filter(|&idx| Some(idx) != source_idx)
                    .and_then(|idx| state.slots[idx].clone())
                    .is_some_and(|slot| slot.kind == IndexEventKind::Created && slot.path == dest);
                state.assimilate_dest(&dest, source_idx);
                if !dest_created_in_batch {
                    state.destroyed.insert(dest.clone());
                }
                let source_idx = state.get(&old);
                // W12 MEDIUM-4 (fuzz follow-up): dest aliasing a
                // different live slot forces fresh-push order;
                // see the workspace twin for the rationale.
                let dest_alias = state
                    .get(&dest)
                    .filter(|&idx| Some(idx) != source_idx && state.slots[idx].is_some());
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
                                // W12 MEDIUM-4: defensive Removed(old)
                                // when vacating a recorded destination.
                                let intermediate_destroyed = state.destroyed.remove(&old);
                                if dest_alias.is_some() {
                                    state.tombstone(idx);
                                    state.push_event(ev(IndexEventKind::Created, dest, None));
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
                                if slot.kind == IndexEventKind::Renamed && slot.path == old =>
                            {
                                let src =
                                    slot.old_path.clone().unwrap_or_else(|| slot.path.clone());
                                let intermediate_destroyed = state.destroyed.remove(&old);
                                if dest_alias.is_some() {
                                    state.tombstone(idx);
                                    if src == dest {
                                        state.push_event(ev(IndexEventKind::Modified, dest, None));
                                    } else {
                                        state.push_event(ev(
                                            IndexEventKind::Renamed,
                                            dest,
                                            Some(src),
                                        ));
                                    }
                                } else if src == dest {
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
                                // W12 MEDIUM-4: defensive Removed for
                                // a vacated recorded destination.
                                let prev_dest = slot.path.clone();
                                let dup_src =
                                    slot.old_path.clone().unwrap_or_else(|| prev_dest.clone());
                                let vacated_destroyed =
                                    prev_dest != dest && state.destroyed.remove(&prev_dest);
                                if dest_alias.is_some() {
                                    state.tombstone(idx);
                                    state.push_event(ev(
                                        IndexEventKind::Renamed,
                                        dest,
                                        Some(dup_src),
                                    ));
                                } else {
                                    state.repath(idx, dest);
                                }
                                if vacated_destroyed {
                                    state.push_event(ev(IndexEventKind::Removed, prev_dest, None));
                                }
                            }
                            Some(_) => {
                                if dest_alias.is_some() {
                                    state.tombstone(idx);
                                    state.push_event(event);
                                } else {
                                    state.replace(idx, event);
                                }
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
    state.repair_existence(&raw_ops);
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
        // L3 + W12 MEDIUM-4: Renamed(a->b) then Removed(b) nets to
        // Removed(a) plus a defensive Removed(b) for a possible
        // pre-existing b destroyed by the rename.
        let out = coalesce(vec![renamed("a", "b"), ev(IndexEventKind::Removed, "b")]);
        assert_eq!(
            out,
            vec![
                ev(IndexEventKind::Removed, "a"),
                ev(IndexEventKind::Removed, "b")
            ]
        );
    }

    #[test]
    fn rename_chain_collapses() {
        // L3 + W12 MEDIUM-4: a->b->c collapses to a->c, plus a
        // defensive Removed(b) (b may have pre-existed under a->b).
        let out = coalesce(vec![renamed("a", "b"), renamed("b", "c")]);
        assert_eq!(
            out,
            vec![renamed("a", "c"), ev(IndexEventKind::Removed, "b")]
        );
    }

    #[test]
    fn preexisting_intermediate_destroyed_by_chain_and_delete_w12m4() {
        // W11 MEDIUM-4 repros (full-start), index coalescer twin.
        let out = coalesce(vec![renamed("a", "b"), renamed("b", "c")]);
        assert_eq!(
            out,
            vec![renamed("a", "c"), ev(IndexEventKind::Removed, "b")]
        );
        let out = coalesce(vec![renamed("a", "b"), ev(IndexEventKind::Removed, "b")]);
        assert_eq!(
            out,
            vec![
                ev(IndexEventKind::Removed, "a"),
                ev(IndexEventKind::Removed, "b")
            ]
        );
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
        // W12 MEDIUM-4: plus defensive Removed(b).
        assert_eq!(
            out,
            vec![
                ev(IndexEventKind::Modified, "a"),
                ev(IndexEventKind::Removed, "b")
            ]
        );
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
