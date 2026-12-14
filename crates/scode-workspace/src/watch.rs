//! Debounced filesystem watcher (090 §3): `notify-debouncer-full`
//! at 75 ms from the first event in a window, one watcher per
//! workspace root, lazy subdirectory adds, output batches of at
//! most 1000 [`FsEvent`]s (larger batches are truncated to 1000
//! and followed by [`WatchEvent::RescanNeeded`]; a backend error /
//! queue overflow also yields `RescanNeeded` — never a silent miss).
//!
//! Coalescing (pure, benchable, unit-tested below): create+delete
//! in one window drops both; delete+create becomes Modified;
//! create+modify stays Created; modify+delete becomes Removed;
//! rename pairs (already stitched by the debouncer via file IDs)
//! collapse to one `Renamed`, rename chains collapse, and
//! create-then-rename becomes a single Created at the new path.
//! The default ignore set is `.git .hg .svn node_modules target
//! .nsh` plus user excludes from settings. `.gitignore` files are
//! NOT parsed here — the `ignore` crate is deliberately not a
//! dependency of this crate; the gap is documented in the W5 report.

use notify::event::{ModifyKind, RenameMode};
use notify::{EventKind, RecursiveMode};
use notify_debouncer_full::{DebounceEventResult, Debouncer, RecommendedCache, new_debouncer};
use scode_proto::{ErrorCode, ScodeError, ScodeResult};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, RecvTimeoutError, TryRecvError, channel};
use std::time::Duration;

/// Maximum events per emitted batch (090 §3: ≤ 1k per batch).
pub const MAX_WATCH_BATCH: usize = 1000;

/// Default debounce window: 75 ms from the first event.
pub const DEFAULT_DEBOUNCE: Duration = Duration::from_millis(75);

/// Default ignored directory/file names (090 §3).
pub const DEFAULT_IGNORES: [&str; 6] = [".git", ".hg", ".svn", "node_modules", "target", ".nsh"];

/// Kind of a coalesced filesystem event.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FsEventKind {
    /// Path was created.
    Created,
    /// Path content changed.
    Modified,
    /// Path was removed.
    Removed,
    /// Path was renamed from `old_path` to `path`.
    Renamed,
}

/// One coalesced filesystem event.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FsEvent {
    /// What happened.
    pub kind: FsEventKind,
    /// Subject path (rename destination for `Renamed`).
    pub path: PathBuf,
    /// Rename source; `Some` only for `Renamed`.
    pub old_path: Option<PathBuf>,
}

impl FsEvent {
    /// A Created event.
    #[must_use]
    pub fn created(path: impl Into<PathBuf>) -> Self {
        Self {
            kind: FsEventKind::Created,
            path: path.into(),
            old_path: None,
        }
    }

    /// A Modified event.
    #[must_use]
    pub fn modified(path: impl Into<PathBuf>) -> Self {
        Self {
            kind: FsEventKind::Modified,
            path: path.into(),
            old_path: None,
        }
    }

    /// A Removed event.
    #[must_use]
    pub fn removed(path: impl Into<PathBuf>) -> Self {
        Self {
            kind: FsEventKind::Removed,
            path: path.into(),
            old_path: None,
        }
    }

    /// A Renamed event (`old` → `new`).
    #[must_use]
    pub fn renamed(old: impl Into<PathBuf>, new: impl Into<PathBuf>) -> Self {
        Self {
            kind: FsEventKind::Renamed,
            path: new.into(),
            old_path: Some(old.into()),
        }
    }
}

/// One watcher emission: a coalesced batch, or a rescan demand.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WatchEvent {
    /// Coalesced events (≤ [`MAX_WATCH_BATCH`]).
    Batch(Vec<FsEvent>),
    /// Backend overflow/error or an over-limit batch: rebuild the
    /// index incrementally; never silently miss changes (090 §3).
    RescanNeeded,
}

/// Result of coalescing with a batch limit.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CoalesceOutcome {
    /// Coalesced events, truncated to the limit.
    pub events: Vec<FsEvent>,
    /// Whether the untruncated result exceeded the limit (the
    /// caller must also emit `RescanNeeded`).
    pub rescan_needed: bool,
}

/// Glob match supporting `*` and `?` only (no character classes);
/// iterative two-pointer scan, no recursion on hostile patterns.
fn glob_match(pattern: &str, text: &str) -> bool {
    let pat: Vec<char> = pattern.chars().collect();
    let txt: Vec<char> = text.chars().collect();
    let (mut p, mut t) = (0usize, 0usize);
    let (mut star_p, mut star_t): (Option<usize>, usize) = (None, 0);
    while t < txt.len() {
        if p < pat.len() && (pat[p] == '?' || pat[p] == txt[t]) {
            p += 1;
            t += 1;
        } else if p < pat.len() && pat[p] == '*' {
            star_p = Some(p);
            star_t = t;
            p += 1;
        } else if let Some(sp) = star_p {
            p = sp + 1;
            star_t += 1;
            t = star_t;
        } else {
            return false;
        }
    }
    while p < pat.len() && pat[p] == '*' {
        p += 1;
    }
    p == pat.len()
}

/// Ignore matcher: default names + user excludes (090 §3).
/// An exclude without wildcards or separators matches any path
/// component; with `*`/`?` it glob-matches the file name, the whole
/// path, or any `/`-suffix of the path; with `/` it matches a path
/// suffix exactly. Matching is spelling-based (no fs access).
#[derive(Clone, Debug)]
pub struct IgnoreSet {
    names: HashSet<String>,
    patterns: Vec<String>,
}

impl IgnoreSet {
    /// Defaults plus user excludes (e.g. from `files.exclude`).
    #[must_use]
    pub fn new(user_excludes: &[String]) -> Self {
        let mut names: HashSet<String> = DEFAULT_IGNORES.iter().map(|s| s.to_string()).collect();
        let mut patterns = Vec::new();
        for exclude in user_excludes {
            let exclude = exclude.trim();
            if exclude.is_empty() {
                continue;
            }
            if exclude.contains('*') || exclude.contains('?') || exclude.contains('/') {
                patterns.push(exclude.trim_matches('/').to_string());
            } else {
                names.insert(exclude.to_string());
            }
        }
        Self { names, patterns }
    }

    /// Empty ignore set (no defaults) — for tests/callers managing
    /// their own filtering.
    #[must_use]
    pub fn empty() -> Self {
        Self {
            names: HashSet::new(),
            patterns: Vec::new(),
        }
    }

    /// Whether `path` is ignored.
    #[must_use]
    pub fn is_ignored(&self, path: &Path) -> bool {
        for component in path.components() {
            let text = component.as_os_str().to_string_lossy();
            if self.names.contains(text.as_ref()) {
                return true;
            }
        }
        if self.patterns.is_empty() {
            return false;
        }
        let full = path.to_string_lossy().replace('\\', "/");
        let file_name = path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        for pattern in &self.patterns {
            if glob_match(pattern, &file_name) || glob_match(pattern, &full) {
                return true;
            }
            // Any suffix after a separator (relative excludes).
            let mut rest: &str = &full;
            while let Some(pos) = rest.find('/') {
                rest = &rest[pos + 1..];
                if glob_match(pattern, rest) {
                    return true;
                }
            }
            if !pattern.contains('*')
                && !pattern.contains('?')
                && (full == *pattern
                    || full.ends_with(&format!("/{pattern}"))
                    || full.ends_with(&format!("{pattern}/")))
            {
                return true;
            }
        }
        false
    }
}

/// Tombstone-slot coalescer state (W7 H3): slots are never
/// removed or rebuilt during a batch — a dropped event becomes
/// a `None` tombstone and the path index is patched in place,
/// so adversarial bursts (create+delete-all) stay linear
/// instead of the previous quadratic index-rebuild per event.
struct Coalescer {
    slots: Vec<Option<FsEvent>>,
    index: HashMap<PathBuf, usize>,
    /// Destinations whose pre-existing file was destroyed by a
    /// rename overwrite in this batch (W9 M1c): if a later chain
    /// move carries that destination's new file elsewhere, a
    /// `Removed(dest)` must still be emitted for the original.
    destroyed: HashSet<PathBuf>,
}

impl Coalescer {
    fn new() -> Self {
        Self {
            slots: Vec::new(),
            index: HashMap::new(),
            destroyed: HashSet::new(),
        }
    }

    /// Assimilates a pending event at `dest` before a rename
    /// overwrites it (W9 M1c): a pending `Renamed(p->dest)`
    /// becomes `Removed(p)` (p's file was destroyed at dest),
    /// Created/Modified/Removed slots at dest are tombstoned
    /// (Modified/Removed destinations are recorded in
    /// `destroyed`). A slot merely vacated from `dest`
    /// (`Renamed(dest->other)`) is untouched. `exempt` is the
    /// rename source slot (chains/duplicates), never assimilated.
    fn assimilate_dest(&mut self, dest: &Path, exempt: Option<usize>) {
        let Some(idx) = self.get(dest) else { return };
        if Some(idx) == exempt {
            return;
        }
        let Some(slot) = self.slots[idx].clone() else {
            return;
        };
        match slot.kind {
            FsEventKind::Renamed if slot.path == dest => {
                let origin = slot.old_path.clone().unwrap_or_else(|| slot.path.clone());
                self.destroyed.insert(dest.to_path_buf());
                self.replace(idx, FsEvent::removed(origin));
            }
            FsEventKind::Created => {
                self.tombstone(idx);
            }
            FsEventKind::Modified | FsEventKind::Removed => {
                self.destroyed.insert(dest.to_path_buf());
                self.tombstone(idx);
            }
            _ => {}
        }
    }

    fn get(&self, path: &Path) -> Option<usize> {
        self.index.get(path).copied()
    }

    fn slot_kind(&self, idx: usize) -> Option<FsEventKind> {
        self.slots.get(idx).and_then(|s| s.as_ref()).map(|e| e.kind)
    }

    fn push_event(&mut self, event: FsEvent) -> usize {
        let idx = self.slots.len();
        self.index.insert(event.path.clone(), idx);
        if let Some(old) = &event.old_path {
            self.index.insert(old.clone(), idx);
        }
        self.slots.push(Some(event));
        idx
    }

    fn clear_keys(&mut self, idx: usize, event: &FsEvent) {
        if self.index.get(&event.path) == Some(&idx) {
            self.index.remove(&event.path);
        }
        if let Some(old) = &event.old_path
            && self.index.get(old) == Some(&idx)
        {
            self.index.remove(old);
        }
    }

    fn replace(&mut self, idx: usize, event: FsEvent) {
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
}

/// Coalesces `raw` into at most `max_batch` events, reporting
/// whether truncation happened (090 §3 batching rule).
///
/// Rules (over tombstone slots): create+delete drops both;
/// delete+create becomes Modified; create/modify/rename followed
/// by more of the same stays put; modify+delete becomes Removed;
/// rename pairs collapse, chains collapse to the first source,
/// and create-then-rename becomes Created at the destination.
/// W9 MEDIUM-1 fixes: (a) a file created at a rename source is
/// kept (`Renamed(a->b)+Created(a)`), mirroring the Modified arm;
/// (b) rename-back chains (`a->b->a`) become Modified, never a
/// self-rename `Renamed(a->a)`; (c) a rename overwriting a
/// destination with a pending event assimilates that slot first
/// (a pending `Renamed(x->dest)` becomes `Removed(x)` — the
/// overwritten file is gone — while Created/Modified/Removed
/// destination slots are tombstoned and remembered in
/// `destroyed`, so a later chain move away from that destination
/// still emits `Removed(dest)` for the pre-existing file).
#[must_use]
pub fn coalesce_with_limit(raw: &[FsEvent], max_batch: usize) -> CoalesceOutcome {
    let mut state = Coalescer::new();
    for event in raw {
        match event.kind {
            FsEventKind::Created => match state.get(&event.path) {
                Some(idx) => {
                    let is_rename_source = state.slot_kind(idx) == Some(FsEventKind::Renamed)
                        && state.slots[idx]
                            .as_ref()
                            .is_some_and(|s| s.old_path.as_deref() == Some(event.path.as_path()));
                    if is_rename_source {
                        // New file at the rename source (W9 M1a).
                        state.push_event(FsEvent::created(event.path.clone()));
                    } else if state.slot_kind(idx) == Some(FsEventKind::Removed)
                        && let Some(slot) = state.slots[idx].as_mut()
                        && slot.path == event.path
                    {
                        // delete+create -> modified
                        slot.kind = FsEventKind::Modified;
                    }
                    // Created/Modified/Renamed(dest) already cover it.
                }
                None => {
                    state.push_event(event.clone());
                }
            },
            FsEventKind::Modified => match state.get(&event.path) {
                Some(idx) => {
                    let recreated_at_old = state.slot_kind(idx) == Some(FsEventKind::Renamed)
                        && state.slots[idx]
                            .as_ref()
                            .is_some_and(|s| s.old_path.as_deref() == Some(event.path.as_path()));
                    if recreated_at_old {
                        // A new file appeared at the rename source.
                        state.push_event(FsEvent::created(event.path.clone()));
                    }
                    // Created/Modified/Renamed already cover it;
                    // Removed then Modified stays Removed (drop).
                }
                None => {
                    state.push_event(event.clone());
                }
            },
            FsEventKind::Removed => match state.get(&event.path) {
                Some(idx) => match state.slot_kind(idx) {
                    Some(FsEventKind::Created) => {
                        // create+delete -> drop both (tombstone)
                        state.tombstone(idx);
                    }
                    Some(FsEventKind::Modified) => {
                        if let Some(slot) = state.slots[idx].as_mut() {
                            slot.kind = FsEventKind::Removed;
                            slot.old_path = None;
                        }
                    }
                    Some(FsEventKind::Renamed) => {
                        let (at_dest, old_path) = match state.slots[idx].as_ref() {
                            Some(slot) => (
                                slot.path == event.path,
                                slot.old_path.clone().unwrap_or_else(|| slot.path.clone()),
                            ),
                            None => (false, event.path.clone()),
                        };
                        if at_dest {
                            // Renamed then destination deleted:
                            // net effect is the source is gone.
                            state.replace(idx, FsEvent::removed(old_path));
                        }
                        // Removal of the rename source is already
                        // represented by the rename itself (drop).
                    }
                    _ => {}
                },
                None => {
                    state.push_event(event.clone());
                }
            },
            FsEventKind::Renamed => {
                let old = event.old_path.clone().unwrap_or_else(|| event.path.clone());
                let dest = event.path.clone();
                if old == dest {
                    // Raw self-rename: treat as a modification of
                    // the destination if uncovered (W9 M1b guard).
                    if state.get(&dest).is_none() {
                        state.push_event(FsEvent::modified(dest));
                    }
                    continue;
                }
                let source_idx = state.get(&old);
                // Assimilate a pending destination event first
                // (W9 M1c), exempting the source slot itself
                // (rename chains / duplicate renames).
                state.assimilate_dest(&dest, source_idx);
                // Assimilation may have repointed the source key.
                let source_idx = state.get(&old);
                match source_idx {
                    None => {
                        state.push_event(event.clone());
                    }
                    Some(idx) => {
                        let slot_desc = state.slots[idx].clone();
                        match slot_desc {
                            Some(slot) if slot.kind == FsEventKind::Created && slot.path == old => {
                                // create+rename -> Created at destination
                                state.repath(idx, dest);
                            }
                            Some(slot) if slot.kind == FsEventKind::Renamed && slot.path == old => {
                                // Rename chain src->old->dest.
                                let src =
                                    slot.old_path.clone().unwrap_or_else(|| slot.path.clone());
                                let intermediate_destroyed = state.destroyed.remove(&old);
                                if src == dest {
                                    // Rename back: net Modified(src),
                                    // never a self-rename (W9 M1b).
                                    state.replace(idx, FsEvent::modified(dest));
                                } else {
                                    state.repath(idx, dest);
                                }
                                if intermediate_destroyed {
                                    // The pre-existing file at the
                                    // intermediate path was destroyed
                                    // by the first rename and is not
                                    // represented by the chain (W9 M1c).
                                    state.push_event(FsEvent::removed(old.clone()));
                                }
                            }
                            Some(slot)
                                if slot.kind == FsEventKind::Renamed
                                    && slot.old_path.as_deref() == Some(old.as_path()) =>
                            {
                                // Duplicate / re-issued rename from
                                // the same source: keep one rename,
                                // repointed at the latest destination.
                                state.repath(idx, dest);
                            }
                            Some(_) => {
                                // Modified/Removed source (or a slot
                                // reached via its old key): the rename
                                // supersedes it in place.
                                state.replace(idx, event.clone());
                            }
                            None => {
                                state.push_event(event.clone());
                            }
                        }
                    }
                }
            }
        }
    }
    let mut events: Vec<FsEvent> = state.slots.into_iter().flatten().collect();
    let rescan_needed = events.len() > max_batch;
    if rescan_needed {
        events.truncate(max_batch);
    }
    CoalesceOutcome {
        events,
        rescan_needed,
    }
}
/// Coalesces `raw` with the standard 1000-event batch limit.
#[must_use]
pub fn coalesce(raw: &[FsEvent]) -> Vec<FsEvent> {
    coalesce_with_limit(raw, MAX_WATCH_BATCH).events
}

fn notify_error(action: &str, path: &Path, error: &notify::Error) -> ScodeError {
    let code = match error.kind {
        notify::ErrorKind::PathNotFound => ErrorCode::NotFound,
        _ => ErrorCode::Io,
    };
    ScodeError::new(code, format!("watch {action} {}: {error}", path.display()))
        .with_source(path.display().to_string())
}

/// Watcher for one workspace root (090 §3: one watcher per root;
/// the caller owns the one-per-root discipline).
pub struct Watcher {
    debouncer: Debouncer<notify::RecommendedWatcher, RecommendedCache>,
    receiver: Receiver<DebounceEventResult>,
    ignore: IgnoreSet,
    root: PathBuf,
    pending_rescan: bool,
}

impl Watcher {
    /// Watches `root` recursively with the standard 75 ms debounce.
    pub fn new(root: impl AsRef<Path>, user_excludes: &[String]) -> ScodeResult<Self> {
        Self::with_timeout(root, DEFAULT_DEBOUNCE, user_excludes)
    }

    /// Watches `root` recursively with an explicit debounce window.
    pub fn with_timeout(
        root: impl AsRef<Path>,
        debounce: Duration,
        user_excludes: &[String],
    ) -> ScodeResult<Self> {
        let root_buf = root.as_ref().to_path_buf();
        let (sender, receiver) = channel::<DebounceEventResult>();
        let mut debouncer = new_debouncer(debounce, None, sender).map_err(|e| {
            ScodeError::new(
                ErrorCode::Io,
                format!("watch create debouncer for {}: {e}", root_buf.display()),
            )
        })?;
        debouncer
            .watch(&root_buf, RecursiveMode::Recursive)
            .map_err(|e| notify_error("watch root", &root_buf, &e))?;
        Ok(Self {
            debouncer,
            receiver,
            ignore: IgnoreSet::new(user_excludes),
            root: root_buf,
            pending_rescan: false,
        })
    }

    /// The watched root (exactly one).
    #[must_use]
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// The ignore matcher in effect.
    #[must_use]
    pub fn ignore(&self) -> &IgnoreSet {
        &self.ignore
    }

    /// Lazily adds a subdirectory watch (non-recursive add; the
    /// recursive root watch already covers it on most backends, and
    /// the debouncer deduplicates roots).
    pub fn add_path(&mut self, path: impl AsRef<Path>) -> ScodeResult<()> {
        let path = path.as_ref();
        self.debouncer
            .watch(path, RecursiveMode::NonRecursive)
            .map_err(|e| notify_error("watch add", path, &e))
    }

    fn convert(&mut self, result: DebounceEventResult) -> WatchEvent {
        match result {
            Err(_errors) => WatchEvent::RescanNeeded,
            Ok(debounced) => {
                let raw = translate(&debounced);
                let filtered: Vec<FsEvent> = raw
                    .into_iter()
                    .filter(|event| {
                        !self.ignore.is_ignored(&event.path)
                            && !event
                                .old_path
                                .as_ref()
                                .is_some_and(|old| self.ignore.is_ignored(old))
                    })
                    .collect();
                let outcome = coalesce_with_limit(&filtered, MAX_WATCH_BATCH);
                if outcome.rescan_needed {
                    self.pending_rescan = true;
                }
                WatchEvent::Batch(outcome.events)
            }
        }
    }

    /// Non-blocking: next emission if one is queued. A pending
    /// rescan demand (from an over-limit batch) is emitted first.
    pub fn poll(&mut self) -> ScodeResult<Option<WatchEvent>> {
        if self.pending_rescan {
            self.pending_rescan = false;
            return Ok(Some(WatchEvent::RescanNeeded));
        }
        match self.receiver.try_recv() {
            Ok(result) => Ok(Some(self.convert(result))),
            Err(TryRecvError::Empty) => Ok(None),
            Err(TryRecvError::Disconnected) => Err(ScodeError::new(
                ErrorCode::Io,
                format!("watch {}: event channel disconnected", self.root.display()),
            )),
        }
    }

    /// Blocking-with-timeout receive (channel wait, not a sleep
    /// loop): `None` on timeout with no emission.
    pub fn recv_timeout(&mut self, wait: Duration) -> ScodeResult<Option<WatchEvent>> {
        if self.pending_rescan {
            self.pending_rescan = false;
            return Ok(Some(WatchEvent::RescanNeeded));
        }
        match self.receiver.recv_timeout(wait) {
            Ok(result) => Ok(Some(self.convert(result))),
            Err(RecvTimeoutError::Timeout) => Ok(None),
            Err(RecvTimeoutError::Disconnected) => Err(ScodeError::new(
                ErrorCode::Io,
                format!("watch {}: event channel disconnected", self.root.display()),
            )),
        }
    }
}

/// Translates debounced backend events into our [`FsEvent`] stream
/// before coalescing. Unpaired rename-from becomes Removed and
/// unpaired rename-to becomes Created.
fn translate(events: &[notify_debouncer_full::DebouncedEvent]) -> Vec<FsEvent> {
    let mut out = Vec::new();
    for debounced in events {
        let event = &debounced.event;
        match &event.kind {
            EventKind::Create(_) => {
                for path in &event.paths {
                    out.push(FsEvent::created(path.clone()));
                }
            }
            EventKind::Modify(ModifyKind::Name(RenameMode::Both)) => {
                if event.paths.len() >= 2 {
                    out.push(FsEvent::renamed(
                        event.paths[0].clone(),
                        event.paths[1].clone(),
                    ));
                } else if let Some(path) = event.paths.first() {
                    out.push(FsEvent::modified(path.clone()));
                }
            }
            EventKind::Modify(ModifyKind::Name(RenameMode::From)) => {
                for path in &event.paths {
                    out.push(FsEvent::removed(path.clone()));
                }
            }
            EventKind::Modify(ModifyKind::Name(RenameMode::To)) => {
                for path in &event.paths {
                    out.push(FsEvent::created(path.clone()));
                }
            }
            EventKind::Modify(ModifyKind::Name(_)) => {
                for path in &event.paths {
                    out.push(FsEvent::modified(path.clone()));
                }
            }
            EventKind::Modify(_) => {
                for path in &event.paths {
                    out.push(FsEvent::modified(path.clone()));
                }
            }
            EventKind::Remove(_) => {
                for path in &event.paths {
                    out.push(FsEvent::removed(path.clone()));
                }
            }
            EventKind::Any => {
                for path in &event.paths {
                    out.push(FsEvent::modified(path.clone()));
                }
            }
            EventKind::Access(_) | EventKind::Other => {}
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::TestDir;
    use std::time::Instant;

    fn p(name: &str) -> PathBuf {
        PathBuf::from(name)
    }

    #[test]
    fn coalesce_create_delete_drops_both() {
        let raw = vec![FsEvent::created(p("a")), FsEvent::removed(p("a"))];
        assert!(coalesce(&raw).is_empty());
    }

    #[test]
    fn coalesce_delete_create_becomes_modified() {
        let raw = vec![FsEvent::removed(p("a")), FsEvent::created(p("a"))];
        assert_eq!(coalesce(&raw), vec![FsEvent::modified(p("a"))]);
    }

    #[test]
    fn coalesce_create_modify_stays_created() {
        let raw = vec![
            FsEvent::created(p("a")),
            FsEvent::modified(p("a")),
            FsEvent::modified(p("a")),
        ];
        assert_eq!(coalesce(&raw), vec![FsEvent::created(p("a"))]);
    }

    #[test]
    fn coalesce_modify_delete_becomes_removed() {
        let raw = vec![FsEvent::modified(p("a")), FsEvent::removed(p("a"))];
        assert_eq!(coalesce(&raw), vec![FsEvent::removed(p("a"))]);
    }

    #[test]
    fn coalesce_rename_pairs_and_chains() {
        let raw = vec![FsEvent::renamed(p("a"), p("b"))];
        assert_eq!(coalesce(&raw), raw);
        // Duplicate rename (both backend watches reporting) collapses.
        let dup = vec![
            FsEvent::renamed(p("a"), p("b")),
            FsEvent::renamed(p("a"), p("b")),
        ];
        assert_eq!(coalesce(&dup), vec![FsEvent::renamed(p("a"), p("b"))]);
        // Chain a->b->c collapses to a->c.
        let chain = vec![
            FsEvent::renamed(p("a"), p("b")),
            FsEvent::renamed(p("b"), p("c")),
        ];
        assert_eq!(coalesce(&chain), vec![FsEvent::renamed(p("a"), p("c"))]);
        // Create then rename is a Created at the destination.
        let created = vec![FsEvent::created(p("a")), FsEvent::renamed(p("a"), p("b"))];
        assert_eq!(coalesce(&created), vec![FsEvent::created(p("b"))]);
        // Rename then modify destination stays Renamed.
        let followed = vec![FsEvent::renamed(p("a"), p("b")), FsEvent::modified(p("b"))];
        assert_eq!(coalesce(&followed), vec![FsEvent::renamed(p("a"), p("b"))]);
        // Rename then delete destination leaves the source Removed.
        let deleted = vec![FsEvent::renamed(p("a"), p("b")), FsEvent::removed(p("b"))];
        assert_eq!(coalesce(&deleted), vec![FsEvent::removed(p("a"))]);
    }

    #[test]
    fn coalesce_distinct_paths_preserve_order() {
        let raw = vec![
            FsEvent::modified(p("b")),
            FsEvent::created(p("a")),
            FsEvent::removed(p("c")),
        ];
        assert_eq!(coalesce(&raw), raw);
    }

    #[test]
    fn coalesce_limit_truncates_and_flags_rescan() {
        let raw: Vec<FsEvent> = (0..5)
            .map(|i| FsEvent::created(p(&format!("f{i}"))))
            .collect();
        let outcome = coalesce_with_limit(&raw, 3);
        assert_eq!(outcome.events.len(), 3);
        assert!(outcome.rescan_needed);
        let ok = coalesce_with_limit(&raw, 5);
        assert!(!ok.rescan_needed);
        assert_eq!(ok.events.len(), 5);
    }

    #[test]
    fn ignore_set_defaults_and_user_patterns() {
        let ignore = IgnoreSet::new(&["dist".to_string(), "*.log".to_string()]);
        assert!(ignore.is_ignored(Path::new("/ws/.git/config")));
        assert!(ignore.is_ignored(Path::new("/ws/node_modules/x/index.js")));
        assert!(ignore.is_ignored(Path::new("/ws/target/debug/app")));
        assert!(ignore.is_ignored(Path::new("/ws/dist/bundle.js")));
        assert!(ignore.is_ignored(Path::new("/ws/logs/app.log")));
        assert!(!ignore.is_ignored(Path::new("/ws/src/main.rs")));
        assert!(!ignore.is_ignored(Path::new("/ws/.gitignore")));
        assert!(!IgnoreSet::empty().is_ignored(Path::new("/ws/.git/x")));
    }

    fn wait_for(
        watcher: &mut Watcher,
        seen: &mut Vec<FsEvent>,
        what: &str,
        matches: impl Fn(&FsEvent) -> bool,
    ) {
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            if seen.iter().any(&matches) {
                return;
            }
            assert!(
                Instant::now() < deadline,
                "timed out waiting for {what}; seen={seen:?}"
            );
            match watcher.recv_timeout(Duration::from_millis(200)).unwrap() {
                Some(WatchEvent::Batch(batch)) => seen.extend(batch),
                Some(WatchEvent::RescanNeeded) => {}
                None => {}
            }
        }
    }

    #[test]
    fn real_tempdir_create_modify_rename_delete() {
        let dir = TestDir::new("watch-real");
        let root = dir.path().to_path_buf();
        let mut watcher = Watcher::new(&root, &[]).unwrap();
        assert_eq!(watcher.root(), root.as_path());
        let a = root.join("a.txt");
        let b = root.join("b.txt");
        let mut seen: Vec<FsEvent> = Vec::new();

        std::fs::write(&a, b"one").unwrap();
        wait_for(&mut watcher, &mut seen, "create a", |e| {
            e.path == a && matches!(e.kind, FsEventKind::Created | FsEventKind::Modified)
        });

        std::fs::write(&a, b"two").unwrap();
        let before = seen.len();
        wait_for(&mut watcher, &mut seen, "modify a", |e| {
            e.path == a && e.kind == FsEventKind::Modified
        });
        assert!(seen.len() > before);

        std::fs::rename(&a, &b).unwrap();
        wait_for(&mut watcher, &mut seen, "rename a->b", |e| {
            e.kind == FsEventKind::Renamed
                && e.path == b
                && e.old_path.as_deref() == Some(a.as_path())
        });

        std::fs::remove_file(&b).unwrap();
        wait_for(&mut watcher, &mut seen, "delete b", |e| {
            e.path == b && e.kind == FsEventKind::Removed
        });
    }

    #[test]
    fn renamed_then_created_at_source_is_kept_w9m1() {
        // W9 MEDIUM-1(a): a new file at the rename source is not
        // covered by the rename and must be kept.
        let raw = vec![FsEvent::renamed(p("a"), p("b")), FsEvent::created(p("a"))];
        assert_eq!(
            coalesce(&raw),
            vec![FsEvent::renamed(p("a"), p("b")), FsEvent::created(p("a"))]
        );
    }

    #[test]
    fn rename_back_to_source_is_modified_not_self_rename_w9m1() {
        // W9 MEDIUM-1(b): a->b->a must not emit Renamed(a->a).
        let raw = vec![
            FsEvent::renamed(p("a"), p("b")),
            FsEvent::renamed(p("b"), p("a")),
        ];
        let out = coalesce(&raw);
        assert_eq!(out, vec![FsEvent::modified(p("a"))]);
        assert!(out.iter().all(|e| e.old_path.as_ref() != Some(&e.path)));
    }

    #[test]
    fn rename_overwrite_pending_destination_rename_keeps_source_removed_w9m1() {
        // W9 MEDIUM-1(c): x->b then a->b overwrites b; x is gone.
        let raw = vec![
            FsEvent::renamed(p("x"), p("b")),
            FsEvent::renamed(p("a"), p("b")),
        ];
        assert_eq!(
            coalesce(&raw),
            vec![FsEvent::removed(p("x")), FsEvent::renamed(p("a"), p("b"))]
        );
    }

    #[test]
    fn rename_chain_over_modified_intermediate_emits_removed_w9m1() {
        // W9 MEDIUM-1(c): b was modified (pre-existing) then
        // overwritten by a->b, then b->c moves that file to c;
        // the pre-existing b must still be reported removed.
        let raw = vec![
            FsEvent::modified(p("b")),
            FsEvent::renamed(p("a"), p("b")),
            FsEvent::renamed(p("b"), p("c")),
        ];
        assert_eq!(
            coalesce(&raw),
            vec![FsEvent::renamed(p("a"), p("c")), FsEvent::removed(p("b"))]
        );
    }

    #[test]
    fn coalesce_create_delete_burst_is_not_quadratic() {
        // H3: 10k create+delete pairs must coalesce in well under
        // the 16 ms watcher budget scale (pre-fix tombstone-less
        // rebuild measured ~0.9 s at 5k pairs).
        let n = 10_000usize;
        let mut raw: Vec<FsEvent> = Vec::with_capacity(2 * n);
        for i in 0..n {
            raw.push(FsEvent::created(p(&format!("f{i}"))));
        }
        for i in 0..n {
            raw.push(FsEvent::removed(p(&format!("f{i}"))));
        }
        let start = Instant::now();
        let out = coalesce(&raw);
        let elapsed = start.elapsed();
        assert!(out.is_empty(), "create+delete pairs must drop out");
        assert!(
            elapsed < Duration::from_millis(250),
            "coalesce burst took {elapsed:?} (>250ms, quadratic rebuild)"
        );
    }
}
