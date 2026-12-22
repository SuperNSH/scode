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


impl Watcher {
    pub fn convert_probe(&mut self, events: Vec<notify_debouncer_full::DebouncedEvent>) -> WatchEvent {
        self.convert(Ok(events))
    }
}
