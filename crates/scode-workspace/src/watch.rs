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

/// Bound on entries examined when scanning one just-created
/// directory for missed immediate creations (W14 MEDIUM-1);
/// exceeding it flags a rescan instead of scanning unboundedly.
const MAX_CREATED_DIR_SCAN: usize = 1000;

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
    /// Kernel rename cookie of a `Renamed` event (inotify `cookie`,
    /// the backend's tracker): one cookie per `rename(2)`, so two
    /// renames with different cookies moved two different files.
    /// `None` for every other kind and for events built without one.
    pub cookie: Option<u64>,
}

impl FsEvent {
    /// A Created event.
    #[must_use]
    pub fn created(path: impl Into<PathBuf>) -> Self {
        Self {
            kind: FsEventKind::Created,
            path: path.into(),
            old_path: None,
            cookie: None,
        }
    }

    /// A Modified event.
    #[must_use]
    pub fn modified(path: impl Into<PathBuf>) -> Self {
        Self {
            kind: FsEventKind::Modified,
            path: path.into(),
            old_path: None,
            cookie: None,
        }
    }

    /// A Removed event.
    #[must_use]
    pub fn removed(path: impl Into<PathBuf>) -> Self {
        Self {
            kind: FsEventKind::Removed,
            path: path.into(),
            old_path: None,
            cookie: None,
        }
    }

    /// A Renamed event (`old` → `new`).
    #[must_use]
    pub fn renamed(old: impl Into<PathBuf>, new: impl Into<PathBuf>) -> Self {
        Self {
            kind: FsEventKind::Renamed,
            path: new.into(),
            old_path: Some(old.into()),
            cookie: None,
        }
    }

    /// The same event carrying the kernel rename `cookie`.
    #[must_use]
    pub fn with_cookie(mut self, cookie: Option<u64>) -> Self {
        self.cookie = cookie;
        self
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

fn utf8_char_len(bytes: &[u8], at: usize) -> usize {
    let first = bytes[at];
    let len = if first < 0x80 {
        1
    } else if first >= 0xF0 {
        4
    } else if first >= 0xE0 {
        3
    } else if first >= 0xC0 {
        2
    } else {
        1
    };
    len.min(bytes.len() - at)
}

fn glob_match_bytes(pattern: &[u8], text: &[u8]) -> bool {
    let (mut p, mut t) = (0usize, 0usize);
    let (mut star_p, mut star_t): (Option<usize>, usize) = (None, 0);
    while t < text.len() {
        if p < pattern.len() && pattern[p] == b'?' {
            p += 1;
            t += utf8_char_len(text, t);
            continue;
        }
        if p < pattern.len() {
            let plen = utf8_char_len(pattern, p);
            let tlen = utf8_char_len(text, t);
            if plen == tlen && pattern[p..p + plen] == text[t..t + tlen] {
                p += plen;
                t += tlen;
                continue;
            }
        }
        if p < pattern.len() && pattern[p] == b'*' {
            star_p = Some(p);
            star_t = t;
            p += 1;
            continue;
        }
        if let Some(sp) = star_p {
            p = sp + 1;
            star_t += utf8_char_len(text, star_t);
            t = star_t;
            continue;
        }
        return false;
    }
    while p < pattern.len() && pattern[p] == b'*' {
        p += 1;
    }
    p == pattern.len()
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
            let bytes = component.as_os_str().as_encoded_bytes();
            let Ok(text) = std::str::from_utf8(bytes) else {
                return self.is_ignored_lossy(path);
            };
            if self.names.contains(text) {
                return true;
            }
        }
        if self.patterns.is_empty() {
            return false;
        }
        let full_raw = path.as_os_str().as_encoded_bytes();
        let full_owned: Vec<u8>;
        let full: &[u8] = if full_raw.contains(&b'\\') {
            full_owned = full_raw
                .iter()
                .map(|&b| if b == b'\\' { b'/' } else { b })
                .collect();
            &full_owned
        } else {
            full_raw
        };
        let file_name: &[u8] = path
            .file_name()
            .map(|n| n.as_encoded_bytes())
            .unwrap_or(&[]);
        for pattern in &self.patterns {
            let pb = pattern.as_bytes();
            if glob_match_bytes(pb, file_name) || glob_match_bytes(pb, full) {
                return true;
            }
            let mut rest: &[u8] = full;
            while let Some(pos) = rest.iter().position(|&b| b == b'/') {
                rest = &rest[pos + 1..];
                if glob_match_bytes(pb, rest) {
                    return true;
                }
            }
            if !pattern.contains('*') && !pattern.contains('?') {
                if full == pb {
                    return true;
                }
                if full.len() > pb.len()
                    && full[full.len() - pb.len() - 1] == b'/'
                    && &full[full.len() - pb.len()..] == pb
                {
                    return true;
                }
                if full.len() > pb.len()
                    && full[full.len() - 1] == b'/'
                    && &full[full.len() - 1 - pb.len()..full.len() - 1] == pb
                {
                    return true;
                }
            }
        }
        false
    }

    fn is_ignored_lossy(&self, path: &Path) -> bool {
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

    /// W12 MEDIUM-4 (fuzz follow-up): symbolic existence repair.
    /// For valid raw sequences a path's final presence is the
    /// value assigned by its last decisive op (Created/Renamed-in
    /// = present, Removed/Renamed-out = absent, Modified =
    /// present); slot merging can occasionally lose or invert an
    /// assignment (rename dest aliasing another slot's source).
    /// Compare the symbolic finals of `raw` and of the coalesced
    /// slots per path and append a corrective Created/Removed
    /// for every mismatch. Corrections are per-path disjoint, so
    /// appending them in path order is order-safe, and the result
    /// is existence-exact applied to *any* initial set. Paths the
    /// raw batch never decisively touches need no correction.
    fn repair_existence(&mut self, raw: &[FsEvent]) {
        // Fast path: without any Renamed event the per-path
        // Created/Modified/Removed merges are already
        // existence-exact (no dest aliasing or destroyed
        // originals can arise), so the symbolic pass is skipped
        // — this keeps create+delete bursts at pre-repair cost.
        if raw.iter().all(|e| e.kind != FsEventKind::Renamed) {
            return;
        }
        fn apply<'a>(
            finals: &mut HashMap<&'a Path, bool>,
            renamed_out: &mut HashSet<&'a Path>,
            kind: FsEventKind,
            path: &'a Path,
            old: Option<&'a Path>,
            modified_asserts: bool,
        ) {
            match kind {
                FsEventKind::Created => {
                    renamed_out.remove(path);
                    finals.insert(path, true);
                }
                // Raw side: Modified is the identity on presence,
                // except at a rename source (renamed_out), where a
                // new file appeared at the vacated path. Output
                // side: Modified asserts presence (consumers
                // materialise it), so it is decisive-true there.
                FsEventKind::Modified => {
                    if modified_asserts {
                        renamed_out.remove(path);
                        finals.insert(path, true);
                    } else if renamed_out.remove(path) {
                        finals.insert(path, true);
                    }
                }
                FsEventKind::Removed => {
                    renamed_out.remove(path);
                    finals.insert(path, false);
                }
                FsEventKind::Renamed => {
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
            for event in raw {
                apply(
                    &mut raw_final,
                    &mut raw_renamed_out,
                    event.kind,
                    &event.path,
                    event.old_path.as_deref(),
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
            let event = if present {
                FsEvent::created(path)
            } else {
                FsEvent::removed(path)
            };
            self.push_event(event);
        }
    }
}

/// Whether two `Renamed` events carrying these cookies moved two
/// different files: distinct kernel cookies are one `rename(2)` each.
fn two_files(a: &Option<u64>, b: &Option<u64>) -> bool {
    matches!((a, b), (Some(x), Some(y)) if x != y)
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
/// W12 MEDIUM-4: every rename destination is recorded as
/// potentially destroying a pre-existing file (unless created
/// in-batch), so chain collapse, rename-back, and delete of the
/// destination emit a defensive `Removed(dest)` — exact under
/// both empty-start and prepopulated-start application.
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
                        // create+delete -> drop both (tombstone).
                        // W12 MEDIUM-4: if this Created slot sits at a
                        // recorded rename destination, a pre-existing
                        // file there was destroyed by that rename and
                        // its tombstoned Removed slot must still be
                        // reported (the Created file came and went).
                        let was_destroyed = state.destroyed.remove(&event.path);
                        state.tombstone(idx);
                        if was_destroyed {
                            state.push_event(FsEvent::removed(event.path.clone()));
                        }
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
                            // W12 MEDIUM-4: the rename may also have
                            // destroyed a pre-existing destination
                            // file; report it Removed as well.
                            state.replace(idx, FsEvent::removed(old_path));
                            if state.destroyed.remove(&event.path) {
                                state.push_event(FsEvent::removed(event.path.clone()));
                            }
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
                // W12 MEDIUM-4: record every rename destination as
                // potentially destroying a pre-existing file, unless
                // the destination was itself created in this batch.
                // If the destination is later vacated (chain move,
                // rename-back, delete) a defensive Removed(dest) is
                // emitted; without a slot we cannot know whether
                // dest pre-existed, and a spurious Removed is a
                // no-op for consumers.
                let dest_created_in_batch = state
                    .get(&dest)
                    .filter(|&idx| Some(idx) != source_idx)
                    .and_then(|idx| state.slots[idx].clone())
                    .is_some_and(|slot| slot.kind == FsEventKind::Created && slot.path == dest);
                // Assimilate a pending destination event first
                // (W9 M1c), exempting the source slot itself
                // (rename chains / duplicate renames).
                state.assimilate_dest(&dest, source_idx);
                if !dest_created_in_batch {
                    state.destroyed.insert(dest.clone());
                }
                // Assimilation may have repointed the source key.
                let source_idx = state.get(&old);
                // W12 MEDIUM-4 (fuzz follow-up): if `dest` is still
                // mapped to a *different* live slot (typically as
                // that slot's rename source, e.g. pending
                // Renamed(dest->x) while this rename writes dest),
                // merging this rename into the source slot would
                // emit it at the source slot's earlier position and
                // invert raw order (the alias slot's rename happened
                // first). The arms below then tombstone the source
                // slot and push a fresh event at the current
                // position instead of repathing in place.
                let dest_alias = state
                    .get(&dest)
                    .filter(|&idx| Some(idx) != source_idx && state.slots[idx].is_some());
                match source_idx {
                    None => {
                        state.push_event(event.clone());
                    }
                    Some(idx) => {
                        let slot_desc = state.slots[idx].clone();
                        match slot_desc {
                            Some(slot) if slot.kind == FsEventKind::Created && slot.path == old => {
                                // create+rename -> Created at destination.
                                // W12 MEDIUM-4: vacating `old` (a
                                // recorded rename destination) emits
                                // the defensive Removed(old) too.
                                let intermediate_destroyed = state.destroyed.remove(&old);
                                if dest_alias.is_some() {
                                    state.tombstone(idx);
                                    state.push_event(FsEvent::created(dest));
                                } else {
                                    state.repath(idx, dest);
                                }
                                if intermediate_destroyed {
                                    state.push_event(FsEvent::removed(old.clone()));
                                }
                            }
                            Some(slot) if slot.kind == FsEventKind::Renamed && slot.path == old => {
                                // Rename chain src->old->dest.
                                let src =
                                    slot.old_path.clone().unwrap_or_else(|| slot.path.clone());
                                let intermediate_destroyed =
                                    if src == dest && two_files(&slot.cookie, &event.cookie) {
                                        // A swap: the file at `old` left by this
                                        // rename; nothing there was destroyed.
                                        state.destroyed.remove(&old);
                                        false
                                    } else {
                                        state.destroyed.remove(&old)
                                    };
                                if dest_alias.is_some() {
                                    state.tombstone(idx);
                                    if src == dest {
                                        state.push_event(FsEvent::modified(dest));
                                    } else {
                                        state.push_event(FsEvent::renamed(src, dest));
                                    }
                                } else if src == dest && !two_files(&slot.cookie, &event.cookie) {
                                    // Rename back: net Modified(src),
                                    // never a self-rename (W9 M1b).
                                    state.replace(idx, FsEvent::modified(dest));
                                } else if src == dest {
                                    // Two kernel cookies (W73 R-04): two
                                    // files swapped places, not one file
                                    // moved back; both renames stand.
                                    state.push_event(event.clone());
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
                                // W12 MEDIUM-4: vacating the previous
                                // destination emits its defensive
                                // Removed when it was recorded.
                                let prev_dest = slot.path.clone();
                                let dup_src =
                                    slot.old_path.clone().unwrap_or_else(|| prev_dest.clone());
                                let vacated_destroyed =
                                    prev_dest != dest && state.destroyed.remove(&prev_dest);
                                if dest_alias.is_some() {
                                    state.tombstone(idx);
                                    state.push_event(FsEvent::renamed(dup_src, dest));
                                } else {
                                    state.repath(idx, dest);
                                }
                                if vacated_destroyed {
                                    state.push_event(FsEvent::removed(prev_dest));
                                }
                            }
                            Some(_) => {
                                // Modified/Removed source (or a slot
                                // reached via its old key): the rename
                                // supersedes it in place (or, when dest
                                // aliases another live slot, at the
                                // current position — see dest_alias).
                                if dest_alias.is_some() {
                                    state.tombstone(idx);
                                    state.push_event(event.clone());
                                } else {
                                    state.replace(idx, event.clone());
                                }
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
    state.repair_existence(raw);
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

/// W26-M1: drop the spurious Removed(dest) a rename onto
/// a pre-existing destination generates for the overwritten
/// inode. When a batch contains Renamed(src->dest) followed
/// by Removed(dest) and dest still exists at delivery
/// (per the exists predicate), that removal names the overwritten inode,
/// not a later deletion of the moved file, so it must not
/// cancel the rename in coalesce. A later decisive event for
/// the same path (Created / another rename into it, e.g.
/// rename-then-delete-then-recreate in one window) keeps the
/// removal, as does an absent dest (genuine rename-then-delete,
/// the W12 transformation). A removal before the rename is
/// left for coalesce, whose dest assimilation already handles
/// it. Runs only on the convert path, where the filesystem is
/// available; pure coalesce keeps its symbolic semantics.
fn drop_overwritten_dest_removals(events: &mut Vec<FsEvent>, exists: impl Fn(&Path) -> bool) {
    let mut rename_dest_at: HashMap<PathBuf, usize> = HashMap::new();
    for (i, event) in events.iter().enumerate() {
        if event.kind == FsEventKind::Renamed
            && event.old_path.as_deref() != Some(event.path.as_path())
        {
            rename_dest_at.entry(event.path.clone()).or_insert(i);
        }
    }
    if rename_dest_at.is_empty() {
        return;
    }
    let mut later_decisive: HashSet<PathBuf> = HashSet::new();
    let mut exists_cache: HashMap<PathBuf, bool> = HashMap::new();
    let mut drop_idx: HashSet<usize> = HashSet::new();
    for (i, event) in events.iter().enumerate().rev() {
        match event.kind {
            FsEventKind::Created => {
                later_decisive.insert(event.path.clone());
            }
            FsEventKind::Renamed => {
                if event.old_path.as_deref() != Some(event.path.as_path()) {
                    later_decisive.insert(event.path.clone());
                }
            }
            FsEventKind::Removed => {
                let follows_rename = rename_dest_at
                    .get(&event.path)
                    .is_some_and(|&rename_idx| rename_idx < i);
                if follows_rename && !later_decisive.contains(&event.path) {
                    let present = *exists_cache
                        .entry(event.path.clone())
                        .or_insert_with(|| exists(&event.path));
                    if present {
                        drop_idx.insert(i);
                    }
                }
            }
            FsEventKind::Modified => {}
        }
    }
    if drop_idx.is_empty() {
        return;
    }
    let mut idx = 0usize;
    events.retain(|_| {
        let keep = !drop_idx.contains(&idx);
        idx += 1;
        keep
    });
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
    only: Option<PathBuf>,
    revision: u64,
}

impl Watcher {
    /// Watches `root` recursively with the standard 75 ms debounce.
    pub fn new(root: impl AsRef<Path>, user_excludes: &[String]) -> ScodeResult<Self> {
        Self::with_timeout(root, DEFAULT_DEBOUNCE, user_excludes)
    }

    /// Watches one file through its parent directory (non-recursive),
    /// reporting only events that name `file`: a watch on the file
    /// inode itself dies with the first atomic replace (a temp file
    /// renamed over it, the way editors and `FileSystem::write_atomic`
    /// save).
    pub fn new_single_file(file: impl AsRef<Path>, user_excludes: &[String]) -> ScodeResult<Self> {
        let file = file.as_ref().to_path_buf();
        let parent = file.parent().ok_or_else(|| {
            ScodeError::new(
                ErrorCode::NotFound,
                format!("watch {}: the file has no parent directory", file.display()),
            )
        })?;
        let mut watcher = Self::build(
            parent,
            RecursiveMode::NonRecursive,
            DEFAULT_DEBOUNCE,
            user_excludes,
        )?;
        watcher.only = Some(file);
        watcher.ignore = IgnoreSet::empty();
        Ok(watcher)
    }

    /// Watches `root` recursively with an explicit debounce window.
    pub fn with_timeout(
        root: impl AsRef<Path>,
        debounce: Duration,
        user_excludes: &[String],
    ) -> ScodeResult<Self> {
        Self::build(
            root.as_ref(),
            RecursiveMode::Recursive,
            debounce,
            user_excludes,
        )
    }

    fn build(
        root: &Path,
        mode: RecursiveMode,
        debounce: Duration,
        user_excludes: &[String],
    ) -> ScodeResult<Self> {
        let root_buf = root.to_path_buf();
        let (sender, receiver) = channel::<DebounceEventResult>();
        let mut debouncer = new_debouncer(debounce, None, sender).map_err(|e| {
            ScodeError::new(
                ErrorCode::Io,
                format!("watch create debouncer for {}: {e}", root_buf.display()),
            )
        })?;
        debouncer
            .watch(&root_buf, mode)
            .map_err(|e| notify_error("watch root", &root_buf, &e))?;
        Ok(Self {
            debouncer,
            receiver,
            ignore: IgnoreSet::new(user_excludes),
            root: root_buf,
            pending_rescan: false,
            only: None,
            revision: 0,
        })
    }

    /// The watched root (exactly one).
    #[must_use]
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Tree revision: advances by one on every emission this watcher
    /// delivers (a batch of any size or a rescan demand). A consumer that
    /// re-scans the tree can skip the scan while the revision is the one
    /// it last scanned (W73 R-07d).
    #[must_use]
    pub fn revision(&self) -> u64 {
        self.revision
    }

    /// The single file this watcher reports on, when it watches one.
    #[must_use]
    pub fn only(&self) -> Option<&Path> {
        self.only.as_deref()
    }

    /// Retargets a single-file watcher at `path` (best effort: a new
    /// parent directory that cannot be watched is not reported here;
    /// [`Self::retarget`] is the fallible form).
    pub fn set_only(&mut self, path: impl AsRef<Path>) {
        let _ = self.repoint_only(path.as_ref());
    }

    /// Re-points a single-file watcher from `from` to `to` (W71
    /// `follow_move`): fails with `E_NOT_FOUND` when the watcher is not
    /// on `from`, and with the watch error when the new parent directory
    /// cannot be watched. `to` must live on the same filesystem as every
    /// other watched path: no recursive watch is ever added.
    pub fn retarget(&mut self, from: &Path, to: &Path) -> ScodeResult<()> {
        if self.only.as_deref() != Some(from) {
            return Err(ScodeError::new(
                ErrorCode::NotFound,
                format!(
                    "watch {}: the watcher is not on {}",
                    to.display(),
                    from.display()
                ),
            ));
        }
        self.repoint_only(to)
    }

    fn repoint_only(&mut self, to: &Path) -> ScodeResult<()> {
        if let Some(parent) = to.parent()
            && parent != self.root.as_path()
        {
            // W73 R-08: the new parent is watched first; the old one is
            // released only once that succeeded, so a refusal leaves the
            // previous watch (and `only`) untouched.
            self.debouncer
                .watch(parent, RecursiveMode::NonRecursive)
                .map_err(|e| notify_error("watch retarget", parent, &e))?;
            let _ = self.debouncer.unwatch(&self.root);
            self.root = parent.to_path_buf();
        }
        self.only = Some(to.to_path_buf());
        Ok(())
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
        self.revision = self.revision.wrapping_add(1);
        match result {
            Err(_errors) => WatchEvent::RescanNeeded,
            Ok(debounced) => {
                let overflow = debounced.iter().any(|d| d.event.need_rescan());
                let raw = translate(&debounced);
                let mut retargeted_to: Option<PathBuf> = None;
                let mut content_changed = false;
                let mut synthetic_batch: Option<Vec<FsEvent>> = None;
                let mut chain: Vec<PathBuf> = Vec::new();
                if let Some(only) = self.only.clone() {
                    let mut resolved = only.clone();
                    let mut seen: HashSet<PathBuf> = HashSet::new();
                    seen.insert(resolved.clone());
                    let mut entered: Vec<(PathBuf, usize)> = Vec::new();
                    loop {
                        let found = raw.iter().enumerate().find_map(|(idx, event)| {
                            (event.kind == FsEventKind::Renamed
                                && event.old_path.as_deref() == Some(resolved.as_path())
                                && !seen.contains(&event.path))
                            .then_some((idx, event.path.clone()))
                        });
                        let Some((idx, next)) = found else {
                            break;
                        };
                        seen.insert(next.clone());
                        resolved = next.clone();
                        entered.push((next, idx));
                    }
                    chain = entered.iter().map(|(path, _)| path.clone()).collect();
                    let chain_ends_in_removal =
                        !entered.is_empty() && std::fs::symlink_metadata(&resolved).is_err();
                    if !entered.is_empty() && !chain_ends_in_removal {
                        let first_hop = entered[0].1;
                        let chain_sources: Vec<&Path> = entered
                            .iter()
                            .map(|(_, at)| raw[*at].old_path.as_deref().unwrap_or(only.as_path()))
                            .collect();
                        let content_seen = raw.iter().enumerate().any(|(idx, event)| {
                            let entered_at = entered
                                .iter()
                                .find(|(path, _)| event.path == *path)
                                .map(|(_, at)| *at);
                            match entered_at {
                                Some(at) => {
                                    idx > at
                                        && (matches!(
                                            event.kind,
                                            FsEventKind::Created | FsEventKind::Modified
                                        ) || (event.kind == FsEventKind::Renamed
                                            && !chain_sources.iter().any(|source| {
                                                event.old_path.as_deref() == Some(*source)
                                            })))
                                }
                                None => {
                                    idx < first_hop
                                        && event.path == only
                                        && matches!(
                                            event.kind,
                                            FsEventKind::Created | FsEventKind::Modified
                                        )
                                }
                            }
                        });
                        content_changed = content_seen;
                        match self.repoint_only(&resolved) {
                            Ok(()) => {
                                synthetic_batch =
                                    Some(vec![FsEvent::renamed(only.clone(), resolved.clone())]);
                                retargeted_to = Some(resolved);
                            }
                            Err(_) => return WatchEvent::RescanNeeded,
                        }
                    }
                }
                let names_chain_node = |event: &FsEvent, chain: &[PathBuf]| {
                    retargeted_to.is_none() && chain.contains(&event.path)
                };
                let mut filtered: Vec<FsEvent> = match synthetic_batch {
                    Some(batch) => batch,
                    None => raw
                        .into_iter()
                        .filter_map(|event| departures_and_arrivals(event, &self.ignore))
                        .filter(|event| {
                            self.only.is_none()
                                || names_chain_node(event, &chain)
                                || self.only.as_ref().is_some_and(|only| {
                                    event.path == *only
                                        || event.old_path.as_deref() == Some(only.as_path())
                                })
                        })
                        .collect(),
                };
                if filtered.is_empty()
                    && retargeted_to.is_none()
                    && self
                        .only
                        .as_deref()
                        .is_some_and(|only| std::fs::symlink_metadata(only).is_err())
                {
                    return WatchEvent::RescanNeeded;
                }
                // W14 MEDIUM-1: files created inside a
                // just-created directory before the backend
                // registered a watch on it are lost by the OS
                // watcher. Register the new dir watch first,
                // then scan (bounded) and synthesize Created
                // for entries the batch does not mention.
                let created_dirs: Vec<PathBuf> = filtered
                    .iter()
                    .filter(|e| e.kind == FsEventKind::Created)
                    .map(|e| e.path.clone())
                    .filter(|p| std::fs::symlink_metadata(p).is_ok_and(|m| m.is_dir()))
                    .collect();
                let mut scan_truncated = false;
                if !created_dirs.is_empty() {
                    let mut present: HashSet<PathBuf> = filtered
                        .iter()
                        .flat_map(|e| {
                            e.old_path
                                .iter()
                                .chain(std::iter::once(&e.path))
                                .cloned()
                                .collect::<Vec<_>>()
                        })
                        .collect();
                    for dir in &created_dirs {
                        let _ = self.debouncer.watch(dir, RecursiveMode::NonRecursive);
                        let (mut found, truncated) = scan_created_dir(dir, &present, &self.ignore);
                        scan_truncated |= truncated;
                        for ev in &found {
                            present.insert(ev.path.clone());
                        }
                        filtered.append(&mut found);
                    }
                    // Watch subdirs discovered by the scan too,
                    // so later creations inside them are seen.
                    for ev in &filtered {
                        if ev.kind == FsEventKind::Created && created_dirs.contains(&ev.path) {
                            continue;
                        }
                        if ev.kind == FsEventKind::Created
                            && std::fs::symlink_metadata(&ev.path).is_ok_and(|m| m.is_dir())
                        {
                            let _ = self.debouncer.watch(&ev.path, RecursiveMode::NonRecursive);
                        }
                    }
                }
                // W26-M1: a Removed(dest) right after Renamed(src->dest)
                // with dest still present at delivery is the overwritten
                // inode notification, not a deletion of the moved file;
                // drop it before coalescing (see the helper).
                drop_overwritten_dest_removals(&mut filtered, |path| {
                    std::fs::symlink_metadata(path).is_ok()
                });
                let outcome = coalesce_with_limit(&filtered, MAX_WATCH_BATCH);
                let mut events = outcome.events;
                if content_changed
                    && let Some(new_path) = &retargeted_to
                    && !events
                        .iter()
                        .any(|event| event.path == *new_path && event.kind != FsEventKind::Renamed)
                {
                    events.push(FsEvent::modified(new_path.clone()));
                }
                if overflow || outcome.rescan_needed || scan_truncated {
                    self.pending_rescan = true;
                }
                WatchEvent::Batch(events)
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

/// Applies the ignore set to one translated event (W73 R-06): a
/// `Renamed` whose destination is ignored is reported as the
/// `Removed(source)` it means for the watched tree, one whose source is
/// ignored as the `Created(destination)`; a rename between two ignored
/// paths is dropped like every other ignored event. Without this a move
/// into `node_modules/` or `.git/` vanished whole and the document at
/// the source never learned that its file left.
fn departures_and_arrivals(event: FsEvent, ignore: &IgnoreSet) -> Option<FsEvent> {
    if event.kind != FsEventKind::Renamed {
        return (!ignore.is_ignored(&event.path)).then_some(event);
    }
    let from = event.old_path.clone().unwrap_or_else(|| event.path.clone());
    match (ignore.is_ignored(&from), ignore.is_ignored(&event.path)) {
        (false, false) => Some(event),
        (true, false) => Some(FsEvent::created(event.path)),
        (false, true) => Some(FsEvent::removed(from)),
        (true, true) => None,
    }
}

/// Bounded recursive listing of a just-created directory
/// (W14 MEDIUM-1): returns Created events for every entry
/// (files, dirs, symlinks) not already in `present`, plus
/// whether the bound was exceeded (caller then demands a
/// rescan). Symlinked dirs are reported but not descended;
/// ignored paths are neither reported nor descended.
fn scan_created_dir(
    dir: &Path,
    present: &HashSet<PathBuf>,
    ignore: &IgnoreSet,
) -> (Vec<FsEvent>, bool) {
    let mut found: Vec<PathBuf> = Vec::new();
    let mut stack: Vec<PathBuf> = vec![dir.to_path_buf()];
    let mut visited = 0usize;
    let mut truncated = false;
    while let Some(cur) = stack.pop() {
        let Ok(rd) = std::fs::read_dir(&cur) else {
            continue;
        };
        for entry in rd.flatten() {
            visited += 1;
            if visited > MAX_CREATED_DIR_SCAN {
                truncated = true;
                break;
            }
            let path = entry.path();
            if ignore.is_ignored(&path) {
                continue;
            }
            if entry.file_type().is_ok_and(|t| t.is_dir()) {
                stack.push(path.clone());
            }
            if !present.contains(&path) {
                found.push(path);
            }
        }
        if truncated {
            break;
        }
    }
    found.sort();
    found.dedup();
    (found.into_iter().map(FsEvent::created).collect(), truncated)
}

/// Translates debounced backend events into our [`FsEvent`] stream
/// before coalescing. Unpaired rename-from becomes Removed and
/// unpaired rename-to becomes Created, except that an unpaired
/// from/to pair of one emission is joined into `Renamed` only by the
/// kernel rename cookie (the backend's tracker, `notify::Event::tracker`:
/// inotify sets one per `rename(2)`), falling back to a single-candidate
/// pairing when no cookie exists at all — exactly one unpaired from and
/// one unpaired to in the whole emission, every tracker `None` (backends
/// without cookies; the inotify `MOVE_SELF` from carries none). Any
/// other unpaired shape is left as facts: a deletion is never rewritten
/// into a rename (W73 R-04).
fn translate(events: &[notify_debouncer_full::DebouncedEvent]) -> Vec<FsEvent> {
    // W19 (re-fuzz): notify-debouncer-full also emits duplicate
    // unpaired From events for the source of a paired Both
    // rename in the same emission (raw capture: folder renames
    // arrive as Both + From(source)). Downstream, the coalescer
    // can then eat the Renamed (Removed on the rename slot),
    // stranding open docs at the old path.
    // W24-L1: per-endpoint occurrence counts by role, not a
    // whole-emission set. W25 raw captures through the real
    // Watcher (root/subdir files, folders, cross-parent and
    // nested renames, immediate double renames) show a
    // From(dest) in the same emission is a genuine second
    // move-out (a->b then b->outside in one debounce window:
    // emission is exactly Both(a,b) + From(b)), never a
    // duplicate, while From(source) duplicates (folder
    // MOVE_SELF) and To(dest) duplicates are consumed exactly
    // once per Both. A second occurrence in a consumed role
    // (From(source) again, To(dest) again) is a genuine later
    // move and passes through below.
    let mut from_source_counts: HashMap<PathBuf, usize> = HashMap::new();
    let mut to_dest_counts: HashMap<PathBuf, usize> = HashMap::new();
    for d in events {
        if let EventKind::Modify(ModifyKind::Name(RenameMode::Both)) = &d.event.kind
            && d.event.paths.len() >= 2
        {
            *from_source_counts
                .entry(d.event.paths[0].clone())
                .or_insert(0) += 1;
            *to_dest_counts.entry(d.event.paths[1].clone()).or_insert(0) += 1;
        }
    }
    let mut out: Vec<Positioned> = Vec::new();
    let mut unpaired_from: Vec<(usize, PathBuf, Option<u64>)> = Vec::new();
    let mut unpaired_to: Vec<(usize, PathBuf, Option<u64>)> = Vec::new();
    for (position, debounced) in events.iter().enumerate() {
        let event = &debounced.event;
        match &event.kind {
            EventKind::Create(_) => {
                for path in &event.paths {
                    out.push((position, FsEvent::created(path.clone())));
                }
            }
            EventKind::Modify(ModifyKind::Name(RenameMode::Both)) => {
                if event.paths.len() >= 2 {
                    out.push((
                        position,
                        FsEvent::renamed(event.paths[0].clone(), event.paths[1].clone())
                            .with_cookie(cookie_of(event)),
                    ));
                } else if let Some(path) = event.paths.first() {
                    out.push((position, FsEvent::modified(path.clone())));
                }
            }
            EventKind::Modify(ModifyKind::Name(RenameMode::From)) => {
                for path in &event.paths {
                    match from_source_counts.get_mut(path) {
                        Some(remaining) if *remaining > 0 => {
                            *remaining -= 1;
                        }
                        _ => unpaired_from.push((position, path.clone(), cookie_of(event))),
                    }
                }
            }
            EventKind::Modify(ModifyKind::Name(RenameMode::To)) => {
                for path in &event.paths {
                    match to_dest_counts.get_mut(path) {
                        Some(remaining) if *remaining > 0 => {
                            *remaining -= 1;
                        }
                        _ => unpaired_to.push((position, path.clone(), cookie_of(event))),
                    }
                }
            }
            EventKind::Modify(ModifyKind::Name(_)) => {
                for path in &event.paths {
                    out.push((position, FsEvent::modified(path.clone())));
                }
            }
            EventKind::Modify(_) => {
                for path in &event.paths {
                    out.push((position, FsEvent::modified(path.clone())));
                }
            }
            EventKind::Remove(_) => {
                for path in &event.paths {
                    out.push((position, FsEvent::removed(path.clone())));
                }
            }
            EventKind::Any => {
                for path in &event.paths {
                    out.push((position, FsEvent::modified(path.clone())));
                }
            }
            EventKind::Access(_) | EventKind::Other => {}
        }
    }
    out.extend(pair_unpaired_renames(&unpaired_from, &unpaired_to));
    out.sort_by_key(|(position, _)| *position);
    out.into_iter().map(|(_, event)| event).collect()
}

/// The kernel rename cookie of a backend event, if the backend set one.
fn cookie_of(event: &notify::Event) -> Option<u64> {
    event.tracker().map(|tracker| tracker as u64)
}

type Positioned = (usize, FsEvent);

/// Joins the unpaired rename-from/to halves of one emission into
/// `Renamed` events by kernel cookie (see [`translate`]); the halves
/// that stay unpaired become `Removed`/`Created` at their own position.
fn pair_unpaired_renames(
    unpaired_from: &[(usize, PathBuf, Option<u64>)],
    unpaired_to: &[(usize, PathBuf, Option<u64>)],
) -> Vec<Positioned> {
    let mut used_from: HashSet<usize> = HashSet::new();
    let mut used_to: HashSet<usize> = HashSet::new();
    let mut out: Vec<Positioned> = Vec::new();
    let mut from_by_cookie: HashMap<u64, Vec<usize>> = HashMap::new();
    for (index, (_, _, cookie)) in unpaired_from.iter().enumerate() {
        if let Some(cookie) = cookie {
            from_by_cookie.entry(*cookie).or_default().push(index);
        }
    }
    let mut to_by_cookie: HashMap<u64, Vec<usize>> = HashMap::new();
    for (index, (_, _, cookie)) in unpaired_to.iter().enumerate() {
        if let Some(cookie) = cookie {
            to_by_cookie.entry(*cookie).or_default().push(index);
        }
    }
    let mut paired: Vec<(usize, usize)> = Vec::new();
    for (cookie, froms) in &from_by_cookie {
        if let Some(tos) = to_by_cookie.get(cookie) {
            for (from, to) in froms.iter().zip(tos) {
                paired.push((*from, *to));
            }
        }
    }
    if !unpaired_from.is_empty()
        && !unpaired_to.is_empty()
        && unpaired_from.iter().all(|(_, _, cookie)| cookie.is_none())
        && unpaired_to.iter().all(|(_, _, cookie)| cookie.is_none())
        && unpaired_from.len() == 1
        && unpaired_to.len() == 1
    {
        paired.push((0, 0));
    }
    for (from, to) in paired {
        used_from.insert(from);
        used_to.insert(to);
        let (from_position, from_path, cookie) = &unpaired_from[from];
        let (to_position, to_path, _) = &unpaired_to[to];
        out.push((
            (*from_position).max(*to_position),
            FsEvent::renamed(from_path.clone(), to_path.clone()).with_cookie(*cookie),
        ));
    }
    for (index, (position, path, _)) in unpaired_from.iter().enumerate() {
        if !used_from.contains(&index) {
            out.push((*position, FsEvent::removed(path.clone())));
        }
    }
    for (index, (position, path, _)) in unpaired_to.iter().enumerate() {
        if !used_to.contains(&index) {
            out.push((*position, FsEvent::created(path.clone())));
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

    /// W19 (re-fuzz): debouncer-full emits duplicate unpaired
    /// From(source)/To(dest) events for a Both rename in the
    /// same emission; translate must drop those duplicates
    /// (the coalescer otherwise eats the Renamed and strands
    /// open docs) while passing genuinely unpaired events.
    /// W24-L1 captures (real Watcher, 7 shapes) never produced
    /// a From(dest) duplicate: From(dest) is a genuine second
    /// move-out and passes (see the W24-L1 test below).
    #[test]
    fn w19_translate_drops_duplicate_from_to_of_both_rename() {
        use notify::Event;
        fn deb(kind: EventKind, paths: &[&str]) -> notify_debouncer_full::DebouncedEvent {
            let mut event = Event::new(kind);
            for path in paths {
                event = event.add_path(PathBuf::from(path));
            }
            notify_debouncer_full::DebouncedEvent {
                event,
                time: Instant::now(),
            }
        }
        let both = deb(
            EventKind::Modify(ModifyKind::Name(RenameMode::Both)),
            &["/w/sub", "/w/sub_r"],
        );
        let dup_from_src = deb(
            EventKind::Modify(ModifyKind::Name(RenameMode::From)),
            &["/w/sub"],
        );
        let dup_to_dst = deb(
            EventKind::Modify(ModifyKind::Name(RenameMode::To)),
            &["/w/sub_r"],
        );
        let genuine_from = deb(
            EventKind::Modify(ModifyKind::Name(RenameMode::From)),
            &["/w/other"],
        );
        let out = translate(&[both, dup_from_src, dup_to_dst, genuine_from]);
        assert_eq!(
            out,
            vec![
                FsEvent::renamed(p("/w/sub"), p("/w/sub_r")),
                FsEvent::removed(p("/w/other")),
            ],
            "W19 regression: duplicate From events of a Both rename must be dropped by translate"
        );
    }

    /// W24-L1 regression (red on pre-fix code): duplicate-drop
    /// must be per-occurrence. A second From/To for an endpoint
    /// of a Both rename in the same emission is a genuine later
    /// move-out/move-in (a->b then b->outside within one
    /// debounce window) and must pass through; pre-fix the
    /// whole-emission endpoint set dropped every occurrence,
    /// stranding the doc at b Clean. The W19 same-emission
    /// duplicate cases and the inside chain collapse must
    /// still hold.
    #[test]
    fn w24_l1_translate_second_from_to_of_both_endpoint_passes_through() {
        use notify::Event;
        fn deb(kind: EventKind, paths: &[&str]) -> notify_debouncer_full::DebouncedEvent {
            let mut event = Event::new(kind);
            for path in paths {
                event = event.add_path(PathBuf::from(path));
            }
            notify_debouncer_full::DebouncedEvent {
                event,
                time: Instant::now(),
            }
        }
        fn both(from: &str, to: &str) -> notify_debouncer_full::DebouncedEvent {
            deb(
                EventKind::Modify(ModifyKind::Name(RenameMode::Both)),
                &[from, to],
            )
        }
        fn from(path: &str) -> notify_debouncer_full::DebouncedEvent {
            deb(
                EventKind::Modify(ModifyKind::Name(RenameMode::From)),
                &[path],
            )
        }
        fn to(path: &str) -> notify_debouncer_full::DebouncedEvent {
            deb(EventKind::Modify(ModifyKind::Name(RenameMode::To)), &[path])
        }
        // Real captured shape (W25): immediate a->b->outside
        // arrives as exactly Both(a,b) + From(b); the From(b)
        // is genuine and must pass.
        let out = translate(&[both("/w/a", "/w/b"), from("/w/b")]);
        assert_eq!(
            out,
            vec![
                FsEvent::renamed(p("/w/a"), p("/w/b")),
                FsEvent::removed(p("/w/b"))
            ],
            "W24-L1 regression: genuine From(b) after Both(a->b) was dropped (expected Removed(b) to pass through)"
        );
        // Folder then move-out (captured): Both + genuine
        // From(dest) + duplicate From(source); only the
        // duplicate is consumed.
        let out = translate(&[both("/w/r", "/w/r2"), from("/w/r2"), from("/w/r")]);
        assert_eq!(
            out,
            vec![
                FsEvent::renamed(p("/w/r"), p("/w/r2")),
                FsEvent::removed(p("/w/r2"))
            ],
            "W24-L1 regression: folder move-out From(dest) must pass while duplicate From(source) is dropped"
        );
        // Plain folder rename (captured): Both + duplicate
        // From(source) only; the duplicate is consumed.
        let out = translate(&[both("/w/sub", "/w/sub_r"), from("/w/sub")]);
        assert_eq!(
            out,
            vec![FsEvent::renamed(p("/w/sub"), p("/w/sub_r"))],
            "W19/W24-L1 regression: duplicate From(source) of a folder Both rename must be dropped"
        );
        let out = translate(&[both("/w/a", "/w/b"), to("/w/b"), to("/w/b")]);
        assert_eq!(
            out,
            vec![
                FsEvent::renamed(p("/w/a"), p("/w/b")),
                FsEvent::created(p("/w/b"))
            ],
            "W24-L1 regression: genuine second To(b) after Both(a->b) was dropped by whole-set duplicate suppression (expected Created(b) to pass through)"
        );
        let out = translate(&[
            both("/w/sub", "/w/sub_r"),
            from("/w/sub"),
            to("/w/sub_r"),
            from("/w/other"),
        ]);
        assert_eq!(
            out,
            vec![
                FsEvent::renamed(p("/w/sub"), p("/w/sub_r")),
                FsEvent::removed(p("/w/other")),
            ],
            "W24-L1/W19 regression: single duplicates of a Both rename must still be dropped"
        );
        let out = translate(&[
            both("/w/a", "/w/b"),
            both("/w/b", "/w/c"),
            from("/w/a"),
            from("/w/b"),
            from("/w/b"),
            to("/w/c"),
        ]);
        assert_eq!(
            out,
            vec![
                FsEvent::renamed(p("/w/a"), p("/w/b")),
                FsEvent::renamed(p("/w/b"), p("/w/c")),
                FsEvent::removed(p("/w/b")),
            ],
            "W24-L1 regression: chain counts by role (From(b) dup of Both(b->c) source consumed once, second From(b) passes; To(c) dup consumed)"
        );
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
        // Chain a->b->c collapses to a->c. W12 MEDIUM-4: b may have
        // pre-existed (renamed over), so a defensive Removed(b)
        // follows the collapsed rename.
        let chain = vec![
            FsEvent::renamed(p("a"), p("b")),
            FsEvent::renamed(p("b"), p("c")),
        ];
        assert_eq!(
            coalesce(&chain),
            vec![FsEvent::renamed(p("a"), p("c")), FsEvent::removed(p("b"))]
        );
        // Create then rename is a Created at the destination.
        let created = vec![FsEvent::created(p("a")), FsEvent::renamed(p("a"), p("b"))];
        assert_eq!(coalesce(&created), vec![FsEvent::created(p("b"))]);
        // Rename then modify destination stays Renamed.
        let followed = vec![FsEvent::renamed(p("a"), p("b")), FsEvent::modified(p("b"))];
        assert_eq!(coalesce(&followed), vec![FsEvent::renamed(p("a"), p("b"))]);
        // Rename then delete destination leaves the source Removed.
        let deleted = vec![FsEvent::renamed(p("a"), p("b")), FsEvent::removed(p("b"))];
        // W12 MEDIUM-4: b may have pre-existed under the rename.
        assert_eq!(
            coalesce(&deleted),
            vec![FsEvent::removed(p("a")), FsEvent::removed(p("b"))]
        );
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

    fn oracle_is_ignored(ignore: &IgnoreSet, path: &Path) -> bool {
        for component in path.components() {
            let text = component.as_os_str().to_string_lossy();
            if ignore.names.contains(text.as_ref()) {
                return true;
            }
        }
        if ignore.patterns.is_empty() {
            return false;
        }
        let full = path.to_string_lossy().replace('\\', "/");
        let file_name = path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        for pattern in &ignore.patterns {
            if glob_match(pattern, &file_name) || glob_match(pattern, &full) {
                return true;
            }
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

    #[test]
    fn ignore_set_matches_string_oracle_on_differential_fixtures() {
        let sets = [
            IgnoreSet::new(&[
                "dist".to_string(),
                "*.log".to_string(),
                "caf?".to_string(),
                "*_module_*.rs".to_string(),
                "pkg99/*".to_string(),
                "*.tmp".to_string(),
                "vendor/bundle.js".to_string(),
                "x?y".to_string(),
                "*".to_string(),
            ]),
            IgnoreSet::new(&[]),
            IgnoreSet::new(&[
                "café.rs".to_string(),
                "café*".to_string(),
                "caf?".to_string(),
            ]),
            IgnoreSet::empty(),
        ];
        let mut paths: Vec<PathBuf> = [
            "/ws/.git/config",
            "/ws/node_modules/x/index.js",
            "/ws/target/debug/app",
            "/ws/dist/bundle.js",
            "/ws/logs/app.log",
            "/ws/src/main.rs",
            "/ws/.gitignore",
            "café.rs",
            "/ws/café.rs",
            "/ws/cafés/x",
            "/ws/xcafé",
            "/ws/caf.rs",
            "/ws/cafx",
            "/ws/pkg99/mod0/main_module_0.rs",
            "/ws/pkg99x/main.rs",
            "/ws/a/vendor/b.tmp",
            "/ws/a.tmp",
            "/ws/*star.rs",
            "/ws/*.rs",
            "/ws/star*.rs",
            "/ws/a\\b.tmp",
            "/ws/a\\b/c.log",
            "vendor/bundle.js",
            "/ws/vendor/bundle.js",
            "/ws/logs/app.log/",
            "/ws/main_module_0.rs",
            "/ws/xyz",
            "/ws/x/y",
        ]
        .iter()
        .map(PathBuf::from)
        .collect();
        #[cfg(unix)]
        {
            use std::os::unix::ffi::OsStringExt as _;
            for raw in [
                vec![b'/', 0xFF, b'.', b'r', b's'],
                vec![
                    b'/', b'w', b's', b'/', b'c', b'a', b'f', 0xFF, b'.', b'r', b's',
                ],
                vec![
                    b'/', 0xFF, b'd', b'i', b'r', b'/', b'm', b'a', b'i', b'n', b'.', b'r', b's',
                ],
                vec![
                    b'/', 0xFF, b'/', b'.', b'g', b'i', b't', b'/', b'c', b'o', b'n', b'f', b'i',
                    b'g',
                ],
            ] {
                paths.push(PathBuf::from(std::ffi::OsString::from_vec(raw)));
            }
        }
        for ignore in &sets {
            for path in &paths {
                assert_eq!(
                    ignore.is_ignored(path),
                    oracle_is_ignored(ignore, path),
                    "differential mismatch for {path:?} against {ignore:?}"
                );
            }
        }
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
    fn single_file_watcher_reports_only_its_file_and_survives_an_atomic_replace() {
        let dir = TestDir::new("watch-single");
        let root = dir.path().to_path_buf();
        let file = root.join("watched.txt");
        let sibling = root.join("sibling.txt");
        std::fs::write(&file, b"v1").unwrap();
        std::fs::write(&sibling, b"s1").unwrap();
        let mut watcher = Watcher::new_single_file(&file, &[]).unwrap();
        assert_eq!(watcher.root(), root.as_path());
        assert_eq!(watcher.only(), Some(file.as_path()));
        let mut seen: Vec<FsEvent> = Vec::new();
        let names_file =
            |e: &FsEvent| e.path == file || e.old_path.as_deref() == Some(file.as_path());
        let wait_since = |watcher: &mut Watcher,
                          seen: &mut Vec<FsEvent>,
                          from: usize,
                          what: &str,
                          matches: &dyn Fn(&FsEvent) -> bool| {
            let deadline = Instant::now() + Duration::from_secs(5);
            loop {
                if seen[from..].iter().any(matches) {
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
        };

        std::fs::write(&sibling, b"s2").unwrap();
        std::fs::write(&file, b"v2").unwrap();
        wait_since(
            &mut watcher,
            &mut seen,
            0,
            "modify watched",
            &|e: &FsEvent| names_file(e) && e.kind == FsEventKind::Modified,
        );

        let before_replace = seen.len();
        std::fs::write(&sibling, b"s3").unwrap();
        let tmp = root.join("watched.txt.tmp");
        std::fs::write(&tmp, b"v3").unwrap();
        std::fs::rename(&tmp, &file).unwrap();
        wait_since(
            &mut watcher,
            &mut seen,
            before_replace,
            "atomic replace of watched",
            &|e: &FsEvent| names_file(e),
        );

        let before_late_write = seen.len();
        std::fs::write(&file, b"v4").unwrap();
        wait_since(
            &mut watcher,
            &mut seen,
            before_late_write,
            "modify after the replace",
            &|e: &FsEvent| names_file(e) && e.kind == FsEventKind::Modified,
        );
        assert!(
            seen.iter()
                .all(|e| e.path != sibling && e.old_path.as_deref() != Some(sibling.as_path())),
            "sibling events must be filtered: {seen:?}"
        );
    }

    #[test]
    fn single_file_watcher_set_only_follows_a_rename() {
        let dir = TestDir::new("watch-single-retarget");
        let root = dir.path().to_path_buf();
        let file = root.join("watched.txt");
        let renamed = root.join("watched2.txt");
        std::fs::write(&file, b"v1").unwrap();
        let mut watcher = Watcher::new_single_file(&file, &[]).unwrap();
        std::fs::rename(&file, &renamed).unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            let hit = match watcher.recv_timeout(Duration::from_millis(200)).unwrap() {
                Some(WatchEvent::Batch(batch)) => batch.iter().any(|e| {
                    e.kind == FsEventKind::Renamed
                        && e.path == renamed
                        && e.old_path.as_deref() == Some(file.as_path())
                }),
                _ => false,
            };
            if hit {
                break;
            }
            assert!(Instant::now() < deadline, "timed out waiting for rename");
        }
        watcher.set_only(&renamed);
        assert_eq!(watcher.only(), Some(renamed.as_path()));
        std::fs::write(&renamed, b"v2").unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            let hit = match watcher.recv_timeout(Duration::from_millis(200)).unwrap() {
                Some(WatchEvent::Batch(batch)) => batch
                    .iter()
                    .any(|e| e.kind == FsEventKind::Modified && e.path == renamed),
                _ => false,
            };
            if hit {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "timed out waiting for modify after set_only"
            );
        }
    }

    #[test]
    fn single_file_watcher_same_batch_rename_then_write_retargets_and_reports_new_name() {
        let dir = TestDir::new("watch-single-rename-write");
        let root = dir.path().to_path_buf();
        let file = root.join("watched.txt");
        let renamed = root.join("watched2.txt");
        std::fs::write(&file, b"v1").unwrap();
        let mut watcher = Watcher::new_single_file(&file, &[]).unwrap();
        std::fs::rename(&file, &renamed).unwrap();
        std::fs::write(&renamed, b"v2").unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            let batch = match watcher.recv_timeout(Duration::from_millis(200)).unwrap() {
                Some(WatchEvent::Batch(batch)) => batch,
                _ => Vec::new(),
            };
            let hit = batch.iter().any(|e| {
                e.kind == FsEventKind::Renamed
                    && e.path == renamed
                    && e.old_path.as_deref() == Some(file.as_path())
            });
            if hit {
                assert_eq!(watcher.only(), Some(renamed.as_path()));
                assert!(
                    batch
                        .iter()
                        .any(|e| e.kind == FsEventKind::Modified && e.path == renamed),
                    "same-batch rename+write lost the new-name write: {batch:?}"
                );
                assert!(
                    batch
                        .iter()
                        .all(|e| e.path == renamed
                            || e.old_path.as_deref() == Some(renamed.as_path())),
                    "unexpected filtered event in same-batch rename+write: {batch:?}"
                );
                break;
            }
            assert!(
                Instant::now() < deadline,
                "timed out waiting for same-batch rename+write"
            );
        }
    }

    #[test]
    fn single_file_watcher_same_batch_rename_then_old_name_recreate_drops_old_noise() {
        let dir = TestDir::new("watch-single-rename-recreate");
        let root = dir.path().to_path_buf();
        let file = root.join("watched.txt");
        let renamed = root.join("watched2.txt");
        std::fs::write(&file, b"v1").unwrap();
        let mut watcher = Watcher::new_single_file(&file, &[]).unwrap();
        std::fs::rename(&file, &renamed).unwrap();
        std::fs::write(&file, b"new-old").unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            let batch = match watcher.recv_timeout(Duration::from_millis(200)).unwrap() {
                Some(WatchEvent::Batch(batch)) => batch,
                _ => Vec::new(),
            };
            let hit = batch.iter().any(|e| {
                e.kind == FsEventKind::Renamed
                    && e.path == renamed
                    && e.old_path.as_deref() == Some(file.as_path())
            });
            if hit {
                assert_eq!(watcher.only(), Some(renamed.as_path()));
                assert!(
                    batch.iter().all(|e| e.path != file),
                    "old-name recreation noise survived retarget: {batch:?}"
                );
                break;
            }
            assert!(
                Instant::now() < deadline,
                "timed out waiting for same-batch rename+recreate"
            );
        }
    }

    #[test]
    fn single_file_watcher_under_default_ignored_component_reports_changes() {
        let dir = TestDir::new("watch-single-ignored");
        let root = dir.path().to_path_buf();
        let target = root.join("target");
        std::fs::create_dir_all(&target).unwrap();
        let file = target.join("build.log");
        std::fs::write(&file, b"v1").unwrap();
        let mut watcher = Watcher::new_single_file(&file, &[]).unwrap();
        assert!(!watcher.ignore().is_ignored(&file));
        std::fs::write(&file, b"v2").unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            let hit = match watcher.recv_timeout(Duration::from_millis(200)).unwrap() {
                Some(WatchEvent::Batch(batch)) => batch
                    .iter()
                    .any(|e| e.kind == FsEventKind::Modified && e.path == file),
                _ => false,
            };
            if hit {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "timed out waiting for ignored-component file event"
            );
        }
    }

    #[test]
    fn backup_rename_then_rewrite_at_source_keeps_rename_and_source_event() {
        let src = p("a.txt");
        let backup = p("a.txt~");
        let raw = vec![
            FsEvent::renamed(src.clone(), backup.clone()),
            FsEvent::created(src.clone()),
            FsEvent::modified(src.clone()),
        ];
        let out = coalesce(&raw);
        assert!(out.iter().any(|e| {
            e.kind == FsEventKind::Renamed
                && e.old_path.as_deref() == Some(src.as_path())
                && e.path == backup
        }));
        assert!(out.iter().any(|e| {
            e.path == src && matches!(e.kind, FsEventKind::Created | FsEventKind::Modified)
        }));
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
        // W12 MEDIUM-4: the first rename may have destroyed a
        // pre-existing b.
        assert_eq!(
            out,
            vec![FsEvent::modified(p("a")), FsEvent::removed(p("b"))]
        );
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
    fn preexisting_intermediate_destroyed_by_chain_and_delete_w12m4() {
        // W11 MEDIUM-4 repros (full-start): a->b overwrites a
        // pre-existing b; vacating b must still report Removed(b).
        let chain = vec![
            FsEvent::renamed(p("a"), p("b")),
            FsEvent::renamed(p("b"), p("c")),
        ];
        assert_eq!(
            coalesce(&chain),
            vec![FsEvent::renamed(p("a"), p("c")), FsEvent::removed(p("b"))]
        );
        let deleted = vec![FsEvent::renamed(p("a"), p("b")), FsEvent::removed(p("b"))];
        assert_eq!(
            coalesce(&deleted),
            vec![FsEvent::removed(p("a")), FsEvent::removed(p("b"))]
        );
    }

    #[test]
    fn created_dir_immediate_files_are_synthesized_w14m1() {
        // W13 MEDIUM-1: a file created inside a just-created
        // directory (before the OS watcher registers the new
        // dir) must still be delivered, synthesized by scanning
        // the created directory.
        let dir = TestDir::new("watch-newdir-w14m1");
        let root = dir.path().to_path_buf();
        let mut watcher = Watcher::new(&root, &[]).unwrap();
        let newdir = root.join("fresh");
        std::fs::create_dir(&newdir).unwrap();
        let inner = newdir.join("e.txt");
        std::fs::write(&inner, b"hi").unwrap();
        let nested = newdir.join("sub");
        std::fs::create_dir(&nested).unwrap();
        let nested_file = nested.join("n.txt");
        std::fs::write(&nested_file, b"n").unwrap();
        let mut seen: Vec<FsEvent> = Vec::new();
        // W26-L3: either file can arrive as Modified instead of
        // Created (the batch mentioned the path, so the scan
        // correctly synthesizes no duplicate Created; captured
        // pre-fix at 2/30 isolated runs, e.txt and n.txt alike).
        // Delivery is what matters: accept Created|Modified.
        wait_for(&mut watcher, &mut seen, "created e.txt in new dir", |e| {
            e.path == inner && matches!(e.kind, FsEventKind::Created | FsEventKind::Modified)
        });
        wait_for(
            &mut watcher,
            &mut seen,
            "created n.txt in nested dir",
            |e| {
                e.path == nested_file
                    && matches!(e.kind, FsEventKind::Created | FsEventKind::Modified)
            },
        );
    }

    /// W26-M1 regression (red on pre-fix code): renaming a
    /// folder onto a pre-existing empty destination makes the
    /// kernel report the overwritten destination inode's
    /// removal in the same emission as the rename
    /// (Both(src->dest) + Remove(dest)). When dest still
    /// exists at delivery, that Removed(dest) is the
    /// overwritten inode, not a later deletion of the moved
    /// file: convert must drop it so the rename survives.
    /// Pre-fix coalesce rewrote the pair to
    /// [Removed(src), Removed(dest)], stranding open docs
    /// DeletedOnDisk at the old path.
    #[test]
    fn w26_m1_convert_rename_overwrite_dest_exists_keeps_rename() {
        use notify::Event;
        fn deb(kind: EventKind, paths: &[&str]) -> notify_debouncer_full::DebouncedEvent {
            let mut event = Event::new(kind);
            for path in paths {
                event = event.add_path(PathBuf::from(path));
            }
            notify_debouncer_full::DebouncedEvent {
                event,
                time: Instant::now(),
            }
        }
        let dir = TestDir::new("watch-w26m1-present");
        let root = dir.path().to_path_buf();
        let other = root.join("other");
        let sub = root.join("sub");
        std::fs::create_dir_all(&other).unwrap();
        std::fs::write(other.join("moved1.txt"), b"moved\n").unwrap();
        std::fs::create_dir(&sub).unwrap();
        let mut watcher = Watcher::new(&root, &[]).unwrap();
        let batch = vec![
            deb(
                EventKind::Modify(ModifyKind::Name(RenameMode::Both)),
                &[other.to_str().unwrap(), sub.to_str().unwrap()],
            ),
            deb(
                EventKind::Remove(notify::event::RemoveKind::Any),
                &[sub.to_str().unwrap()],
            ),
        ];
        match watcher.convert(Ok(batch)) {
            WatchEvent::Batch(events) => assert_eq!(
                events,
                vec![FsEvent::renamed(other.clone(), sub.clone())],
                "W26-M1 regression: rename-overwrite Removed(dest) cancelled the rename although dest exists at delivery"
            ),
            WatchEvent::RescanNeeded => panic!("unexpected RescanNeeded"),
        }
    }

    /// W26-M1 control: a genuine rename-then-delete in one
    /// batch (dest absent at delivery) keeps the W12
    /// transformation [Removed(src), Removed(dest)].
    #[test]
    fn w26_m1_convert_rename_then_delete_dest_absent_keeps_w12() {
        use notify::Event;
        fn deb(kind: EventKind, paths: &[&str]) -> notify_debouncer_full::DebouncedEvent {
            let mut event = Event::new(kind);
            for path in paths {
                event = event.add_path(PathBuf::from(path));
            }
            notify_debouncer_full::DebouncedEvent {
                event,
                time: Instant::now(),
            }
        }
        let dir = TestDir::new("watch-w26m1-absent");
        let root = dir.path().to_path_buf();
        let other = root.join("other");
        let sub = root.join("sub");
        std::fs::create_dir_all(&other).unwrap();
        let mut watcher = Watcher::new(&root, &[]).unwrap();
        let batch = vec![
            deb(
                EventKind::Modify(ModifyKind::Name(RenameMode::Both)),
                &[other.to_str().unwrap(), sub.to_str().unwrap()],
            ),
            deb(
                EventKind::Remove(notify::event::RemoveKind::Any),
                &[sub.to_str().unwrap()],
            ),
        ];
        match watcher.convert(Ok(batch)) {
            WatchEvent::Batch(events) => assert_eq!(
                events,
                vec![
                    FsEvent::removed(other.clone()),
                    FsEvent::removed(sub.clone())
                ],
                "W26-M1 control: genuine rename-then-delete (dest absent) must keep the W12 Removed pair"
            ),
            WatchEvent::RescanNeeded => panic!("unexpected RescanNeeded"),
        }
    }

    /// W26-M1 helper cases (synthetic existence predicate):
    /// dest present drops the overwritten-inode removal, dest
    /// absent and delete-then-recreate keep it, and a removal
    /// before the rename is left to coalesce assimilation.
    #[test]
    fn w26_m1_drop_overwritten_dest_removals_predicate_cases() {
        let mut raw = vec![FsEvent::renamed(p("a"), p("b")), FsEvent::removed(p("b"))];
        drop_overwritten_dest_removals(&mut raw, |path| path == p("b"));
        assert_eq!(raw, vec![FsEvent::renamed(p("a"), p("b"))]);
        assert_eq!(coalesce(&raw), vec![FsEvent::renamed(p("a"), p("b"))]);
        let mut raw = vec![FsEvent::renamed(p("a"), p("b")), FsEvent::removed(p("b"))];
        drop_overwritten_dest_removals(&mut raw, |_| false);
        assert_eq!(raw.len(), 2, "absent dest must keep the removal");
        assert_eq!(
            coalesce(&raw),
            vec![FsEvent::removed(p("a")), FsEvent::removed(p("b"))]
        );
        let mut raw = vec![
            FsEvent::renamed(p("a"), p("b")),
            FsEvent::removed(p("b")),
            FsEvent::created(p("b")),
        ];
        drop_overwritten_dest_removals(&mut raw, |path| path == p("b"));
        assert_eq!(raw.len(), 3, "delete-then-recreate must keep the removal");
        let mut raw = vec![FsEvent::removed(p("b")), FsEvent::renamed(p("a"), p("b"))];
        drop_overwritten_dest_removals(&mut raw, |path| path == p("b"));
        assert_eq!(raw.len(), 2, "removal before the rename stays for coalesce");
        assert_eq!(coalesce(&raw), vec![FsEvent::renamed(p("a"), p("b"))]);
    }

    /// W73 R-04: `From(src) + Remove(dest)` with dest present and src
    /// absent at delivery is never rewritten into a rename. Pre-fix the
    /// unpaired-overwrite synthesis did (`rm a b; recreate b` moved the
    /// a document onto b); now the facts stand: two removals.
    #[test]
    fn w73_convert_unpaired_from_plus_remove_is_never_synthesized_into_a_rename() {
        fn deb(kind: EventKind, path: &Path) -> notify_debouncer_full::DebouncedEvent {
            notify_debouncer_full::DebouncedEvent {
                event: notify::Event::new(kind).add_path(path.to_path_buf()),
                time: Instant::now(),
            }
        }
        let dir = TestDir::new("watch-w73-unpaired");
        let root = dir.path().to_path_buf();
        let other = root.join("other");
        let sub = root.join("sub");
        std::fs::write(&other, b"moved\n").unwrap();
        for present in [false, true] {
            if present {
                std::fs::create_dir(&sub).unwrap();
            } else {
                let _ = std::fs::remove_dir(&sub);
            }
            let mut watcher = Watcher::new(&root, &[]).unwrap();
            let batch = vec![
                deb(
                    EventKind::Modify(ModifyKind::Name(RenameMode::From)),
                    &other,
                ),
                deb(EventKind::Remove(notify::event::RemoveKind::Any), &sub),
            ];
            match watcher.convert(Ok(batch)) {
                WatchEvent::Batch(events) => assert_eq!(
                    events,
                    vec![
                        FsEvent::removed(other.clone()),
                        FsEvent::removed(sub.clone())
                    ],
                    "dest present={present}: an unpaired From and a removal are two removals, never a rename"
                ),
                WatchEvent::RescanNeeded => panic!("unexpected RescanNeeded"),
            }
        }
    }

    /// W26-M1 unpaired controls: dest absent keeps the removal
    /// pair; a later Created(dest) (delete-then-recreate) keeps
    /// the pair for coalesce (delete+create becomes Modified).
    /// W73: unchanged by the deletion of the synthesis.
    #[test]
    fn w26_m1_convert_unpaired_overwrite_controls() {
        use notify::Event;
        fn deb(kind: EventKind, paths: &[&str]) -> notify_debouncer_full::DebouncedEvent {
            let mut event = Event::new(kind);
            for path in paths {
                event = event.add_path(PathBuf::from(path));
            }
            notify_debouncer_full::DebouncedEvent {
                event,
                time: Instant::now(),
            }
        }
        let dir = TestDir::new("watch-w26m1-unpaired-controls");
        let root = dir.path().to_path_buf();
        let other = root.join("other");
        let sub = root.join("sub");
        let mut watcher = Watcher::new(&root, &[]).unwrap();
        let absent = vec![
            deb(
                EventKind::Modify(ModifyKind::Name(RenameMode::From)),
                &[other.to_str().unwrap()],
            ),
            deb(
                EventKind::Remove(notify::event::RemoveKind::Any),
                &[sub.to_str().unwrap()],
            ),
        ];
        match watcher.convert(Ok(absent)) {
            WatchEvent::Batch(events) => assert_eq!(
                events,
                vec![
                    FsEvent::removed(other.clone()),
                    FsEvent::removed(sub.clone())
                ],
                "W26-M1 control: unpaired pair with dest absent must stay Removed+Removed"
            ),
            WatchEvent::RescanNeeded => panic!("unexpected RescanNeeded"),
        }
        std::fs::create_dir(&sub).unwrap();
        let recreated = vec![
            deb(
                EventKind::Modify(ModifyKind::Name(RenameMode::From)),
                &[other.to_str().unwrap()],
            ),
            deb(
                EventKind::Remove(notify::event::RemoveKind::Any),
                &[sub.to_str().unwrap()],
            ),
            deb(
                EventKind::Create(notify::event::CreateKind::Any),
                &[sub.to_str().unwrap()],
            ),
        ];
        match watcher.convert(Ok(recreated)) {
            WatchEvent::Batch(events) => assert_eq!(
                events,
                vec![
                    FsEvent::removed(other.clone()),
                    FsEvent::modified(sub.clone())
                ],
                "W26-M1 control: delete-then-recreate of dest must not synthesize a rename"
            ),
            WatchEvent::RescanNeeded => panic!("unexpected RescanNeeded"),
        }
    }

    fn tracked(
        kind: EventKind,
        paths: &[&str],
        cookie: Option<usize>,
    ) -> notify_debouncer_full::DebouncedEvent {
        let mut event = notify::Event::new(kind);
        for path in paths {
            event = event.add_path(PathBuf::from(path));
        }
        if let Some(cookie) = cookie {
            event = event.set_tracker(cookie);
        }
        notify_debouncer_full::DebouncedEvent {
            event,
            time: Instant::now(),
        }
    }

    fn from(path: &str, cookie: Option<usize>) -> notify_debouncer_full::DebouncedEvent {
        tracked(
            EventKind::Modify(ModifyKind::Name(RenameMode::From)),
            &[path],
            cookie,
        )
    }

    fn to(path: &str, cookie: Option<usize>) -> notify_debouncer_full::DebouncedEvent {
        tracked(
            EventKind::Modify(ModifyKind::Name(RenameMode::To)),
            &[path],
            cookie,
        )
    }

    /// W73 R-04: unpaired rename halves are joined only by the kernel
    /// cookie (one `rename(2)` each), or by the documented single-candidate
    /// fallback when no backend set any cookie.
    #[test]
    fn w73_translate_pairs_unpaired_halves_by_kernel_cookie_only() {
        let both = |from: &str, to_: &str, cookie: Option<usize>| {
            tracked(
                EventKind::Modify(ModifyKind::Name(RenameMode::Both)),
                &[from, to_],
                cookie,
            )
        };
        assert_eq!(
            translate(&[from("/w/a", Some(7)), to("/w/b", Some(7))]),
            vec![FsEvent::renamed(p("/w/a"), p("/w/b")).with_cookie(Some(7))],
            "same cookie: one rename"
        );
        assert_eq!(
            translate(&[from("/w/a", Some(7)), to("/w/b", Some(8))]),
            vec![FsEvent::removed(p("/w/a")), FsEvent::created(p("/w/b"))],
            "different cookies: two facts, never a rename"
        );
        assert_eq!(
            translate(&[from("/w/a", None), to("/w/b", None)]),
            vec![FsEvent::renamed(p("/w/a"), p("/w/b"))],
            "no cookies anywhere and exactly one candidate each: the fallback pairs them"
        );
        assert_eq!(
            translate(&[from("/w/a", None), from("/w/c", None), to("/w/b", None)]),
            vec![
                FsEvent::removed(p("/w/a")),
                FsEvent::removed(p("/w/c")),
                FsEvent::created(p("/w/b"))
            ],
            "no cookies and two candidates: nothing is paired"
        );
        assert_eq!(
            translate(&[from("/w/a", Some(1)), to("/w/b", None)]),
            vec![FsEvent::removed(p("/w/a")), FsEvent::created(p("/w/b"))],
            "a cookie on one side only: nothing is paired"
        );
        assert_eq!(
            translate(&[
                from("/w/a", Some(7)),
                tracked(
                    EventKind::Remove(notify::event::RemoveKind::Any),
                    &["/w/x"],
                    None
                ),
                to("/w/b", Some(7)),
            ]),
            vec![
                FsEvent::removed(p("/w/x")),
                FsEvent::renamed(p("/w/a"), p("/w/b")).with_cookie(Some(7))
            ],
            "the joined rename is emitted at the later half's position"
        );
        assert_eq!(
            translate(&[both("/w/a", "/w/b", Some(3)), from("/w/a", None)]),
            vec![FsEvent::renamed(p("/w/a"), p("/w/b")).with_cookie(Some(3))],
            "a Both keeps its cookie; a cookieless duplicate From of its source is still consumed"
        );
    }

    /// W73 R-04: two renames with distinct kernel cookies are two files
    /// (a swap through a temp), never a rename-back; without cookies the
    /// W9 M1b rename-back collapse is unchanged.
    #[test]
    fn w73_coalesce_keeps_a_cookie_swap_and_still_collapses_a_rename_back() {
        let swap = vec![
            FsEvent::renamed(p("a"), p("b")).with_cookie(Some(1)),
            FsEvent::renamed(p("b"), p("a")).with_cookie(Some(2)),
        ];
        assert_eq!(coalesce(&swap), swap, "a swap keeps both renames");
        let dir = TestDir::new("watch-w73-swap");
        let root = dir.path().to_path_buf();
        std::fs::write(root.join("a.txt"), b"A\n").unwrap();
        std::fs::write(root.join("b.txt"), b"A\n").unwrap();
        let mut watcher = Watcher::new(&root, &[]).unwrap();
        let (a, b) = (root.join("a.txt"), root.join("b.txt"));
        let batch = vec![
            tracked(
                EventKind::Modify(ModifyKind::Name(RenameMode::Both)),
                &[a.to_str().unwrap(), b.to_str().unwrap()],
                Some(1),
            ),
            tracked(
                EventKind::Modify(ModifyKind::Name(RenameMode::Both)),
                &[b.to_str().unwrap(), a.to_str().unwrap()],
                Some(2),
            ),
        ];
        assert_eq!(
            watcher.convert(Ok(batch)),
            WatchEvent::Batch(vec![
                FsEvent::renamed(a.clone(), b.clone()).with_cookie(Some(1)),
                FsEvent::renamed(b.clone(), a.clone()).with_cookie(Some(2)),
            ]),
            "delivered: the two renames of the two files, nothing else"
        );
        let chain = vec![
            FsEvent::renamed(p("a"), p("t")).with_cookie(Some(1)),
            FsEvent::renamed(p("t"), p("b")).with_cookie(Some(2)),
        ];
        assert_eq!(
            coalesce(&chain),
            vec![
                FsEvent::renamed(p("a"), p("b")).with_cookie(Some(1)),
                FsEvent::removed(p("t"))
            ],
            "a chain of one file still collapses to its net rename (plus the W12 defensive Removed of the intermediate)"
        );
        assert_eq!(
            coalesce(&[
                FsEvent::renamed(p("a"), p("b")).with_cookie(Some(1)),
                FsEvent::renamed(p("b"), p("a")).with_cookie(None),
            ]),
            vec![FsEvent::modified(p("a")), FsEvent::removed(p("b"))],
            "cookies on one side only: the rename-back rule decides, as without cookies"
        );
    }

    /// W73 R-06: a paired rename into an ignored component is the
    /// departure of the source; one out of an ignored component is the
    /// arrival at the destination; nothing is dropped whole.
    #[test]
    fn w73_convert_reports_renames_across_the_ignore_boundary_as_facts() {
        let dir = TestDir::new("watch-w73-ignored-rename");
        let root = dir.path().to_path_buf();
        std::fs::create_dir_all(root.join("node_modules")).unwrap();
        std::fs::write(root.join("f.txt"), b"v1\n").unwrap();
        let mut watcher = Watcher::new(&root, &[]).unwrap();
        let src = root.join("f.txt");
        let ignored = root.join("node_modules/g.txt");
        let batch = vec![tracked(
            EventKind::Modify(ModifyKind::Name(RenameMode::Both)),
            &[src.to_str().unwrap(), ignored.to_str().unwrap()],
            Some(1),
        )];
        assert_eq!(
            watcher.convert(Ok(batch)),
            WatchEvent::Batch(vec![FsEvent::removed(src.clone())]),
            "into an ignored component: the departure"
        );
        let back = vec![tracked(
            EventKind::Modify(ModifyKind::Name(RenameMode::Both)),
            &[ignored.to_str().unwrap(), src.to_str().unwrap()],
            Some(2),
        )];
        assert_eq!(
            watcher.convert(Ok(back)),
            WatchEvent::Batch(vec![FsEvent::created(src.clone())]),
            "out of an ignored component: the arrival"
        );
        let both_ignored = vec![tracked(
            EventKind::Modify(ModifyKind::Name(RenameMode::Both)),
            &[
                ignored.to_str().unwrap(),
                root.join("node_modules/h.txt").to_str().unwrap(),
            ],
            Some(3),
        )];
        assert_eq!(
            watcher.convert(Ok(both_ignored)),
            WatchEvent::Batch(vec![]),
            "inside the ignored component: dropped like any ignored event"
        );
        assert_eq!(watcher.revision(), 3, "one revision per emission");
    }

    /// W73 R-08: a single-file watch whose new parent cannot be watched
    /// (no read permission) keeps its old watch and its `only`.
    #[test]
    fn w73_retarget_failure_keeps_the_old_watch() {
        let dir = TestDir::new("watch-w73-retarget-order");
        let docs = dir.path().join("docs");
        std::fs::create_dir_all(&docs).unwrap();
        let file = docs.join("watched.txt");
        std::fs::write(&file, b"v1\n").unwrap();
        let locked = dir.path().join("locked");
        std::fs::create_dir_all(&locked).unwrap();
        let mut watcher = Watcher::new_single_file(&file, &[]).unwrap();
        let _ = watcher.poll();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o111)).unwrap();
        }
        let err = watcher.retarget(&file, &locked.join("moved.txt"));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        #[cfg(unix)]
        assert!(
            err.is_err(),
            "an unreadable new parent refuses the retarget: {err:?}"
        );
        #[cfg(not(unix))]
        let _ = err;
        assert_eq!(watcher.only(), Some(file.as_path()), "only is untouched");
        assert_eq!(
            watcher.root(),
            docs.as_path(),
            "the old parent is still watched"
        );
        std::fs::write(&file, b"v2\n").unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        let mut seen = false;
        while Instant::now() < deadline && !seen {
            if let Ok(Some(WatchEvent::Batch(events))) =
                watcher.recv_timeout(Duration::from_millis(200))
            {
                seen = events.iter().any(|e| e.path == file);
            }
        }
        assert!(seen, "the old watch still reports the watched file");
    }

    #[test]
    fn w52_queue_overflow_demand_surfaces_as_rescan_needed() {
        let dir = TestDir::new("watch-w52-overflow");
        let mut watcher = Watcher::new(dir.path(), &[]).unwrap();
        let overflow = notify_debouncer_full::DebouncedEvent {
            event: notify::Event::new(notify::EventKind::Other)
                .set_flag(notify::event::Flag::Rescan),
            time: Instant::now(),
        };
        match watcher.convert(Ok(vec![overflow])) {
            WatchEvent::Batch(events) => assert!(events.is_empty(), "{events:?}"),
            other => panic!("unexpected {other:?}"),
        }
        assert_eq!(
            watcher.poll().unwrap(),
            Some(WatchEvent::RescanNeeded),
            "W52 regression: an inotify queue-overflow demand was dropped by translate (silent miss)"
        );
    }

    /// W71: a rename whose Both half the debouncer loses inside the same
    /// window as an atomic replace of the destination is not an explicit
    /// rename: the watcher stays on the watched path and demands a rescan
    /// (the app surfaces `DeletedOnDisk`; the user may follow explicitly).
    #[test]
    fn w71_single_file_rename_and_atomic_replace_in_one_window_is_a_rescan_not_a_guess() {
        for temp_name in [".watched2.tmp", "tmp.txt"] {
            let dir = TestDir::new("watch-single-rename-atomic");
            let root = dir.path().to_path_buf();
            let file = root.join("watched.txt");
            let renamed = root.join("watched2.txt");
            let tmp = root.join(temp_name);
            std::fs::write(&file, b"v1").unwrap();
            let mut watcher = Watcher::new_single_file(&file, &[]).unwrap();
            std::thread::sleep(Duration::from_millis(250));
            let _ = watcher.poll();
            std::fs::rename(&file, &renamed).unwrap();
            std::fs::write(&tmp, b"v2").unwrap();
            std::fs::rename(&tmp, &renamed).unwrap();
            let mut followed = false;
            let mut rescan = false;
            let mut names_watched = true;
            let deadline = Instant::now() + Duration::from_millis(1400);
            while Instant::now() < deadline {
                match watcher.recv_timeout(Duration::from_millis(150)).unwrap() {
                    Some(WatchEvent::Batch(batch)) => {
                        if batch.iter().any(|e| {
                            e.kind == FsEventKind::Renamed
                                && e.path == renamed
                                && e.old_path.as_deref() == Some(file.as_path())
                        }) {
                            followed = true;
                        }
                        names_watched &= batch.iter().all(|e| {
                            e.path == file || e.old_path.as_deref() == Some(file.as_path())
                        });
                    }
                    Some(WatchEvent::RescanNeeded) => rescan = true,
                    None => {}
                }
            }
            assert!(
                (followed && watcher.only() == Some(renamed.as_path()))
                    || (rescan && watcher.only() == Some(file.as_path()) && names_watched),
                "W71: either the explicit rename is visible and followed, or the watcher stays on the watched path and rescans; only={:?} followed={followed} rescan={rescan}",
                watcher.only()
            );
        }
    }

    /// W71: an old-name recreation after a same-window rename + atomic
    /// replace is a fact about the watched path; the watcher never
    /// guesses the moved file.
    #[test]
    fn w71_single_file_old_name_recreate_after_replace_reports_the_watched_path_only() {
        for temp_name in [".b.tmp", "tmp.txt"] {
            let dir = TestDir::new("watch-w64-old-recreate");
            let root = dir.path().to_path_buf();
            let file = root.join("watched.txt");
            let renamed = root.join("watched2.txt");
            let tmp = root.join(temp_name);
            std::fs::write(&file, b"v1").unwrap();
            let mut watcher = Watcher::new_single_file(&file, &[]).unwrap();
            std::thread::sleep(Duration::from_millis(250));
            let _ = watcher.poll();
            std::fs::rename(&file, &renamed).unwrap();
            std::fs::write(&tmp, b"v2").unwrap();
            std::fs::rename(&tmp, &renamed).unwrap();
            std::fs::write(&file, b"old-recreated").unwrap();
            let deadline = Instant::now() + Duration::from_millis(1400);
            let mut saw_recreation = false;
            while Instant::now() < deadline {
                if let Some(WatchEvent::Batch(batch)) =
                    watcher.recv_timeout(Duration::from_millis(150)).unwrap()
                {
                    assert!(
                        watcher.only() != Some(renamed.as_path()),
                        "W71: the replaced sibling is never guessed: {batch:?}"
                    );
                    assert!(
                        batch.iter().all(
                            |e| e.path == file || e.old_path.as_deref() == Some(file.as_path())
                        ),
                        "W71: only facts about the watched path are reported: {batch:?}"
                    );
                    saw_recreation |= batch
                        .iter()
                        .any(|e| e.path == file && e.kind != FsEventKind::Removed);
                }
            }
            assert!(
                saw_recreation && watcher.only() == Some(file.as_path()),
                "W71: the recreated watched path is reported and stays watched; only={:?}",
                watcher.only()
            );
        }
    }

    #[test]
    fn w62_03_single_file_created_only_sibling_fallback_does_not_hijack() {
        use notify::Event;
        fn deb(kind: EventKind, paths: &[&str]) -> notify_debouncer_full::DebouncedEvent {
            let mut event = Event::new(kind);
            for path in paths {
                event = event.add_path(PathBuf::from(path));
            }
            notify_debouncer_full::DebouncedEvent {
                event,
                time: Instant::now(),
            }
        }
        let dir = TestDir::new("watch-w62-sibling");
        let root = dir.path().to_path_buf();
        let only = root.join("a.txt");
        let sibling = root.join("sibling.txt");
        std::fs::write(&sibling, b"sib\n").unwrap();
        let mut watcher = Watcher::new_single_file(&only, &[]).unwrap();
        let batch = vec![deb(
            EventKind::Create(notify::event::CreateKind::Any),
            &[sibling.to_str().unwrap()],
        )];
        match watcher.convert(Ok(batch)) {
            WatchEvent::RescanNeeded => {}
            other => panic!("W62-03 regression: created-only sibling must not retarget: {other:?}"),
        }
        assert_eq!(watcher.only(), Some(only.as_path()));
    }

    /// W71: the single-file watcher retargets only on an explicit
    /// `Renamed(from = watched, to)`. An overwrite-shaped sibling
    /// (Removed+Created) is never a destination, however unique or
    /// content-identical it looks: the watcher stays on the watched path
    /// and demands a rescan.
    #[test]
    fn w71_single_file_never_retargets_without_an_explicit_rename() {
        use notify::Event;
        fn deb(kind: EventKind, paths: &[&str]) -> notify_debouncer_full::DebouncedEvent {
            let mut event = Event::new(kind);
            for path in paths {
                event = event.add_path(PathBuf::from(path));
            }
            notify_debouncer_full::DebouncedEvent {
                event,
                time: Instant::now(),
            }
        }
        for with_modified in [false, true] {
            let dir = TestDir::new("watch-w71-overwrite-shape");
            let root = dir.path().to_path_buf();
            let only = root.join("a.txt");
            let moved = root.join("b.txt");
            std::fs::write(&moved, b"v1\n").unwrap();
            let mut watcher = Watcher::new_single_file(&only, &[]).unwrap();
            let mut batch = vec![
                deb(
                    EventKind::Remove(notify::event::RemoveKind::Any),
                    &[moved.to_str().unwrap()],
                ),
                deb(
                    EventKind::Create(notify::event::CreateKind::Any),
                    &[moved.to_str().unwrap()],
                ),
            ];
            if with_modified {
                batch.push(deb(
                    EventKind::Modify(ModifyKind::Any),
                    &[moved.to_str().unwrap()],
                ));
            }
            match watcher.convert(Ok(batch)) {
                WatchEvent::RescanNeeded => {}
                other => panic!("W71 regression: overwrite-shaped sibling retargeted: {other:?}"),
            }
            assert_eq!(watcher.only(), Some(only.as_path()));
        }
    }

    #[test]
    fn w62_04_old_name_recreate_emits_no_synthetic_modified_at_new_name() {
        use notify::Event;
        fn deb(kind: EventKind, paths: &[&str]) -> notify_debouncer_full::DebouncedEvent {
            let mut event = Event::new(kind);
            for path in paths {
                event = event.add_path(PathBuf::from(path));
            }
            notify_debouncer_full::DebouncedEvent {
                event,
                time: Instant::now(),
            }
        }
        let dir = TestDir::new("watch-w62-old-recreate");
        let root = dir.path().to_path_buf();
        let old = root.join("a.txt");
        let new = root.join("b.txt");
        std::fs::write(&old, b"old-recreated\n").unwrap();
        std::fs::write(&new, b"v1\n").unwrap();
        let mut watcher = Watcher::new_single_file(&old, &[]).unwrap();
        let batch = vec![
            deb(
                EventKind::Modify(ModifyKind::Name(RenameMode::Both)),
                &[old.to_str().unwrap(), new.to_str().unwrap()],
            ),
            deb(
                EventKind::Create(notify::event::CreateKind::Any),
                &[old.to_str().unwrap()],
            ),
        ];
        match watcher.convert(Ok(batch)) {
            WatchEvent::Batch(events) => {
                assert_eq!(watcher.only(), Some(new.as_path()));
                assert_eq!(events, vec![FsEvent::renamed(old.clone(), new.clone())]);
            }
            other => panic!("W62-04 regression: expected rename-only batch, got {other:?}"),
        }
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

    #[test]
    fn w64_04_fallback_rejects_unrelated_sibling_overwrite_after_rename_delete() {
        use notify::Event;
        fn deb(kind: EventKind, paths: &[&str]) -> notify_debouncer_full::DebouncedEvent {
            let mut event = Event::new(kind);
            for path in paths {
                event = event.add_path(PathBuf::from(path));
            }
            notify_debouncer_full::DebouncedEvent {
                event,
                time: Instant::now(),
            }
        }
        let dir = TestDir::new("watch-w64-sibling-overwrite");
        let root = dir.path().to_path_buf();
        let only = root.join("a.txt");
        let renamed = root.join("renamed.txt");
        let sibling = root.join("sibling.txt");
        std::fs::write(
            &only, b"v1
",
        )
        .unwrap();
        std::fs::write(
            &sibling, b"sib1
",
        )
        .unwrap();
        let mut watcher = Watcher::new_single_file(&only, &[]).unwrap();
        std::fs::rename(&only, &renamed).unwrap();
        std::fs::remove_file(&renamed).unwrap();
        std::fs::remove_file(&sibling).unwrap();
        std::fs::write(
            &sibling, b"sib2
",
        )
        .unwrap();
        let batch = vec![
            deb(
                EventKind::Remove(notify::event::RemoveKind::Any),
                &[renamed.to_str().unwrap()],
            ),
            deb(
                EventKind::Remove(notify::event::RemoveKind::Any),
                &[sibling.to_str().unwrap()],
            ),
            deb(
                EventKind::Create(notify::event::CreateKind::Any),
                &[sibling.to_str().unwrap()],
            ),
            deb(
                EventKind::Modify(ModifyKind::Any),
                &[sibling.to_str().unwrap()],
            ),
        ];
        match watcher.convert(Ok(batch)) {
            WatchEvent::RescanNeeded => {}
            other => panic!("W64-04 regression: sibling overwrite retargeted: {other:?}"),
        }
        assert_eq!(watcher.only(), Some(only.as_path()));
    }

    /// W71: an old-name recreation without any rename event is reported
    /// as a fact about the watched path (the app re-observes it); sibling
    /// overwrite shapes are neither followed nor flagged as ambiguous.
    #[test]
    fn w71_single_file_old_name_recreate_without_rename_event_reports_the_watched_path() {
        use notify::Event;
        fn deb(kind: EventKind, paths: &[&str]) -> notify_debouncer_full::DebouncedEvent {
            let mut event = Event::new(kind);
            for path in paths {
                event = event.add_path(PathBuf::from(path));
            }
            notify_debouncer_full::DebouncedEvent {
                event,
                time: Instant::now(),
            }
        }
        let dir = TestDir::new("watch-w71-old-recreate-no-rename");
        let root = dir.path().to_path_buf();
        let only = root.join("a.txt");
        let moved = root.join("b.txt");
        let other = root.join("other.txt");
        std::fs::write(&only, b"old-recreated\n").unwrap();
        let mut watcher = Watcher::new_single_file(&only, &[]).unwrap();
        let batch = vec![
            deb(
                EventKind::Remove(notify::event::RemoveKind::Any),
                &[moved.to_str().unwrap()],
            ),
            deb(
                EventKind::Create(notify::event::CreateKind::Any),
                &[moved.to_str().unwrap()],
            ),
            deb(
                EventKind::Create(notify::event::CreateKind::Any),
                &[only.to_str().unwrap()],
            ),
            deb(
                EventKind::Create(notify::event::CreateKind::Any),
                &[other.to_str().unwrap()],
            ),
        ];
        match watcher.convert(Ok(batch)) {
            WatchEvent::Batch(events) => assert_eq!(
                events,
                vec![FsEvent::created(only.clone())],
                "W71: the watched path's recreation is reported; nothing is guessed"
            ),
            other => panic!("W71: unexpected {other:?}"),
        }
        assert_eq!(watcher.only(), Some(only.as_path()));
    }

    /// W71: an explicit rename chain whose final path is removed again
    /// within the batch leaves the watcher on the watched path and
    /// reports the net removal there; with the old name recreated the
    /// net fact is a modification of the watched path.
    #[test]
    fn w71_single_file_chain_ending_in_removal_stays_on_the_watched_path() {
        use notify::Event;
        fn deb(kind: EventKind, paths: &[&str]) -> notify_debouncer_full::DebouncedEvent {
            let mut event = Event::new(kind);
            for path in paths {
                event = event.add_path(PathBuf::from(path));
            }
            notify_debouncer_full::DebouncedEvent {
                event,
                time: Instant::now(),
            }
        }
        let dir = TestDir::new("watch-w71-chain-removal");
        let root = dir.path().to_path_buf();
        let only = root.join("a.txt");
        let b = root.join("b.txt");
        let c = root.join("c.txt");
        let mut watcher = Watcher::new_single_file(&only, &[]).unwrap();
        let batch = vec![
            deb(
                EventKind::Modify(ModifyKind::Name(RenameMode::Both)),
                &[only.to_str().unwrap(), b.to_str().unwrap()],
            ),
            deb(
                EventKind::Modify(ModifyKind::Name(RenameMode::Both)),
                &[b.to_str().unwrap(), c.to_str().unwrap()],
            ),
            deb(
                EventKind::Remove(notify::event::RemoveKind::Any),
                &[c.to_str().unwrap()],
            ),
        ];
        match watcher.convert(Ok(batch)) {
            WatchEvent::Batch(events) => {
                assert_eq!(
                    events.first(),
                    Some(&FsEvent::removed(only.clone())),
                    "W71: a chain that ends in removal is a removal of the watched path: {events:?}"
                );
                assert!(
                    events.iter().all(|e| e.kind == FsEventKind::Removed),
                    "{events:?}"
                );
            }
            other => panic!("W71: unexpected {other:?}"),
        }
        assert_eq!(watcher.only(), Some(only.as_path()));
        std::fs::write(&only, b"recreated\n").unwrap();
        let batch = vec![
            deb(
                EventKind::Modify(ModifyKind::Name(RenameMode::Both)),
                &[only.to_str().unwrap(), b.to_str().unwrap()],
            ),
            deb(
                EventKind::Remove(notify::event::RemoveKind::Any),
                &[b.to_str().unwrap()],
            ),
            deb(
                EventKind::Create(notify::event::CreateKind::Any),
                &[only.to_str().unwrap()],
            ),
        ];
        match watcher.convert(Ok(batch)) {
            WatchEvent::Batch(events) => {
                assert_eq!(
                    events.first(),
                    Some(&FsEvent::modified(only.clone())),
                    "W71: rename + delete + old-name recreate nets to a modification of the watched path: {events:?}"
                );
                assert!(
                    events
                        .iter()
                        .all(|e| e.path == only || e.kind == FsEventKind::Removed),
                    "{events:?}"
                );
            }
            other => panic!("W71: unexpected {other:?}"),
        }
        assert_eq!(watcher.only(), Some(only.as_path()));
    }

    /// W66-06 (watcher half): a write to the old name immediately before
    /// an explicit rename, or an atomic replace of the new name inside
    /// the same batch, is reported as a write at the new path.
    #[test]
    fn w71_single_file_rename_reports_pre_rename_writes_and_in_batch_replaces() {
        use notify::Event;
        fn deb(kind: EventKind, paths: &[&str]) -> notify_debouncer_full::DebouncedEvent {
            let mut event = Event::new(kind);
            for path in paths {
                event = event.add_path(PathBuf::from(path));
            }
            notify_debouncer_full::DebouncedEvent {
                event,
                time: Instant::now(),
            }
        }
        for replace_in_batch in [false, true] {
            let dir = TestDir::new("watch-w71-rename-write");
            let root = dir.path().to_path_buf();
            let only = root.join("a.txt");
            let b = root.join("b.txt");
            let tmp = root.join(".b.tmp");
            std::fs::write(&only, b"v1\n").unwrap();
            std::fs::write(&b, b"v2\n").unwrap();
            let mut watcher = Watcher::new_single_file(&only, &[]).unwrap();
            let mut batch = vec![deb(
                EventKind::Modify(ModifyKind::Any),
                &[only.to_str().unwrap()],
            )];
            if replace_in_batch {
                batch.pop();
                batch.push(deb(
                    EventKind::Create(notify::event::CreateKind::Any),
                    &[tmp.to_str().unwrap()],
                ));
            }
            batch.push(deb(
                EventKind::Modify(ModifyKind::Name(RenameMode::Both)),
                &[only.to_str().unwrap(), b.to_str().unwrap()],
            ));
            if replace_in_batch {
                batch.push(deb(
                    EventKind::Modify(ModifyKind::Name(RenameMode::Both)),
                    &[tmp.to_str().unwrap(), b.to_str().unwrap()],
                ));
            }
            match watcher.convert(Ok(batch)) {
                WatchEvent::Batch(events) => assert_eq!(
                    events,
                    vec![
                        FsEvent::renamed(only.clone(), b.clone()),
                        FsEvent::modified(b.clone())
                    ],
                    "W66-06: the write is reported at the new path, the chain is one rename"
                ),
                other => panic!("W71: unexpected {other:?}"),
            }
            assert_eq!(watcher.only(), Some(b.as_path()));
        }
    }

    /// W71: `Watcher::retarget` re-points a single-file watcher at an
    /// explicitly followed path, across directories, and refuses a `from`
    /// the watcher is not on.
    #[test]
    fn w71_single_file_retarget_moves_the_watch_to_the_new_parent() {
        let dir = TestDir::new("watch-w71-retarget");
        let root = dir.path().to_path_buf();
        let a = root.join("a.txt");
        std::fs::write(&a, b"v1\n").unwrap();
        let mut watcher = Watcher::new_single_file(&a, &[]).unwrap();
        let other = root.join("other");
        std::fs::create_dir_all(&other).unwrap();
        let b = other.join("b.txt");
        std::fs::write(&b, b"v1\n").unwrap();
        let wrong = watcher.retarget(&b, &b).map_err(|e| e.code);
        assert_eq!(wrong, Err(ErrorCode::NotFound));
        assert_eq!(watcher.only(), Some(a.as_path()));
        watcher.retarget(&a, &b).expect("retarget");
        assert_eq!(watcher.only(), Some(b.as_path()));
        assert_eq!(watcher.root(), other.as_path());
        std::thread::sleep(Duration::from_millis(250));
        let _ = watcher.poll();
        std::fs::write(&a, b"old\n").unwrap();
        std::fs::write(&b, b"v2\n").unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            let mut seen = Vec::new();
            if let Some(WatchEvent::Batch(batch)) =
                watcher.recv_timeout(Duration::from_millis(200)).unwrap()
            {
                seen.extend(batch);
            }
            assert!(
                seen.iter().all(|e| e.path == b),
                "the old path is silent after retarget: {seen:?}"
            );
            if seen
                .iter()
                .any(|e| e.kind == FsEventKind::Modified && e.path == b)
            {
                break;
            }
            assert!(Instant::now() < deadline, "timed out after retarget");
        }
    }
}
