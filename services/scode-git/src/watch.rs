//! One `notify` watcher per open panel with gitublo's 300 ms debounce, and **no debounce
//! thread**: the pending burst is settled by the `watch` request itself on the worker thread.
//!
//! Adapted from gitublo `core/src/watch.rs` (MIT OR Apache-2.0, Noéwen Boisnard 2026): the
//! `DEBOUNCE` (300 ms) and `MAX_WAIT` (2 s) quiet rules, the `.git/objects`/`.git/lfs`/
//! `fsmonitor--daemon` skip list and the Linux non-recursive work-tree watch. Replaced: the
//! per-folder inotify walk (one watch per directory, hundreds on a big tree) by a single watch
//! on the git dir (recursive) and one on the work-tree root; the `git check-ignore` process
//! spawn on new build folders by nothing (events there are reported, the host decides). A
//! linked work tree also watches its common dir (one level, plus `refs/` recursive): its
//! branches live there, not under the private git dir.
//!
//! Threads: only notify's own backend thread. Raw events set a pending flag and wake the
//! condvar; a blocked `watch` waits for `DEBOUNCE` of quiet (or `MAX_WAIT` since the burst
//! began) and then emits one event per kind in the burst. With no `watch` pending, nothing
//! is scheduled; the next `watch` settles the burst at once when it has already been quiet.

use std::collections::{BTreeSet, VecDeque};
use std::path::{Component, Path};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use notify::{RecommendedWatcher, RecursiveMode, Watcher as _};
use parking_lot::{Condvar, Mutex};
use scode_proto::{ErrorCode, ScodeError, ScodeResult};
use serde::Serialize;

use crate::repo::Repo;

/// Quiet time before a change is reported.
pub const DEBOUNCE: Duration = Duration::from_millis(300);
/// A repository that keeps changing is still reported at least this often.
pub const MAX_WAIT: Duration = Duration::from_secs(2);
/// Longest a `watch` may block.
pub const MAX_WATCH_WAIT: Duration = Duration::from_millis(25_000);
/// Events kept per open panel; older ones are dropped.
pub const BUFFER: usize = 256;

/// What changed in the repository.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum EventKind {
    /// `.git/HEAD` moved (checkout, commit on the current branch).
    Head,
    /// `.git/index` was rewritten (staging).
    Index,
    /// A ref, packed-refs or a reflog changed (commit, fetch, branch).
    Refs,
    /// A file in the work tree changed.
    Workdir,
    /// `.git/config`, hooks or excludes changed.
    Config,
}

/// One debounced event.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub struct WatchEvent {
    /// Kind.
    pub kind: EventKind,
    /// Monotonic sequence; a cursor is the last `seq` seen.
    pub seq: u64,
    /// Wall time (ms since the epoch) the burst was reported.
    pub at_ms: u64,
}

/// What a `watch` returns.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WatchOutcome {
    /// Events after the cursor.
    pub events: Vec<WatchEvent>,
    /// New cursor (the cursor itself when nothing was emitted).
    pub cursor: u64,
    /// Events between the cursor and the oldest returned one were dropped from the buffer.
    pub truncated: bool,
}

#[derive(Default)]
struct State {
    /// Kinds seen since the last emission.
    pending: BTreeSet<EventKind>,
    first_pending: Option<Instant>,
    last_pending: Option<Instant>,
    next_seq: u64,
    events: VecDeque<WatchEvent>,
    /// `seq` of the oldest buffered event.
    oldest: u64,
    /// `seq` of the newest event ever emitted (0 before the first).
    newest: u64,
    /// Raw bursts seen, emitted or still debouncing; a cache key over it goes stale with the
    /// next change, not with the next emission.
    changes: u64,
    /// Set while `close` runs so a blocked `watch` returns at once.
    closed: bool,
}

struct Shared {
    state: Mutex<State>,
    cv: Condvar,
}

/// Watches one open repository. Dropping it drops the notify watcher (its thread exits).
pub struct Watcher {
    shared: Arc<Shared>,
    watcher: Option<RecommendedWatcher>,
}

/// Classifies a path relative to the repository (`git_dir`, then the common dir of a linked
/// work tree, then the work tree). `None` for events that cannot change what the panel shows.
#[must_use]
pub fn classify(
    git_dir: &Path,
    common_dir: &Path,
    workdir: Option<&Path>,
    path: &Path,
) -> Option<EventKind> {
    if let Ok(rel) = path.strip_prefix(git_dir) {
        return classify_git_path(rel);
    }
    if let Ok(rel) = path.strip_prefix(common_dir) {
        return match classify_git_path(rel) {
            // why: the common dir's HEAD is the main work tree's, a ref change for this panel
            Some(EventKind::Head) => Some(EventKind::Refs),
            kind => kind,
        };
    }
    if workdir.is_some_and(|w| path.starts_with(w)) {
        return Some(EventKind::Workdir);
    }
    None
}

/// Kind of a file below a git dir (`objects/` and `lfs/` are noise).
fn classify_git_path(rel: &Path) -> Option<EventKind> {
    let parts: Vec<&str> = rel
        .components()
        .filter_map(|c| match c {
            Component::Normal(s) => s.to_str(),
            _ => None,
        })
        .collect();
    let first = parts.first().copied();
    if matches!(first, Some("objects" | "lfs")) {
        return None;
    }
    if first.is_some_and(|p| p.starts_with("fsmonitor--daemon")) {
        return None;
    }
    Some(match parts.as_slice() {
        ["HEAD"] => EventKind::Head,
        ["index"] | ["index.lock"] => EventKind::Index,
        ["config"] | ["hooks" | "info", ..] | ["description"] => EventKind::Config,
        _ => EventKind::Refs,
    })
}

impl Watcher {
    /// Starts watching `repo`'s git dir (recursive), the common dir of a linked work tree
    /// (one level, plus `refs/` recursive) and the work-tree root (one level).
    pub fn start(repo: &Repo) -> ScodeResult<Self> {
        Self::start_paths(&repo.git_dir, &repo.common_dir, repo.workdir.as_deref())
    }

    /// Watches `git_dir` (recursive), `common_dir` (one level, plus its `refs/` recursive,
    /// when it differs from `git_dir`) and `workdir` (one level).
    pub fn start_paths(
        git_dir: &Path,
        common_dir: &Path,
        workdir: Option<&Path>,
    ) -> ScodeResult<Self> {
        let shared = Arc::new(Shared {
            state: Mutex::new(State {
                oldest: 1,
                ..State::default()
            }),
            cv: Condvar::new(),
        });
        let git_dir = git_dir.to_path_buf();
        let common_dir = if common_dir == git_dir {
            git_dir.clone()
        } else {
            common_dir.to_path_buf()
        };
        let workdir = workdir.map(Path::to_path_buf);
        let event_shared = shared.clone();
        let event_git_dir = git_dir.clone();
        let event_common_dir = common_dir.clone();
        let event_workdir = workdir.clone();
        let mut watcher = notify::recommended_watcher(move |res: notify::Result<notify::Event>| {
            let Ok(event) = res else { return };
            if matches!(event.kind, notify::EventKind::Access(_)) {
                return;
            }
            if event.need_rescan() {
                mark(&event_shared, &[EventKind::Refs, EventKind::Index]);
                return;
            }
            let kinds: Vec<EventKind> = event
                .paths
                .iter()
                .filter_map(|p| {
                    classify(
                        &event_git_dir,
                        &event_common_dir,
                        event_workdir.as_deref(),
                        p,
                    )
                })
                .collect();
            if !kinds.is_empty() {
                mark(&event_shared, &kinds);
            }
        })
        .map_err(|e| ScodeError::new(ErrorCode::Io, "watcher").with_detail(e.to_string()))?;
        watcher
            .watch(&git_dir, RecursiveMode::Recursive)
            .map_err(|e| {
                ScodeError::new(ErrorCode::Io, format!("watch {}", git_dir.display()))
                    .with_detail(e.to_string())
            })?;
        if common_dir != git_dir {
            let mut watch = |target: &Path, mode: RecursiveMode| {
                watcher.watch(target, mode).map_err(|e| {
                    ScodeError::new(ErrorCode::Io, format!("watch {}", target.display()))
                        .with_detail(e.to_string())
                })
            };
            watch(&common_dir, RecursiveMode::NonRecursive)?;
            if common_dir.join("refs").is_dir() {
                watch(&common_dir.join("refs"), RecursiveMode::Recursive)?;
            }
        }
        if let Some(workdir) = &workdir
            && workdir != &git_dir
        {
            watcher
                .watch(workdir, RecursiveMode::NonRecursive)
                .map_err(|e| {
                    ScodeError::new(ErrorCode::Io, format!("watch {}", workdir.display()))
                        .with_detail(e.to_string())
                })?;
        }
        Ok(Self {
            shared,
            watcher: Some(watcher),
        })
    }

    /// A canceller for the host's `cancel` op: sets `flag` and wakes a blocked `watch`.
    pub fn interrupter(&self, flag: Arc<AtomicBool>) -> impl Fn() + Send + use<> {
        let shared = self.shared.clone();
        move || {
            flag.store(true, Ordering::Release);
            shared.cv.notify_all();
        }
    }

    /// Long-poll: returns the events after `cursor`, waiting up to `wait` for new ones.
    /// A pending burst is reported once it has been quiet for [`DEBOUNCE`].
    pub fn watch(
        &self,
        cursor: u64,
        wait: Duration,
        cancelled: &AtomicBool,
    ) -> ScodeResult<WatchOutcome> {
        let deadline = Instant::now() + wait.min(MAX_WATCH_WAIT);
        let mut state = self.shared.state.lock();
        loop {
            if cancelled.load(Ordering::Acquire) {
                return Err(ScodeError::new(ErrorCode::Cancelled, "watch cancelled"));
            }
            if state.closed {
                return Ok(WatchOutcome {
                    events: Vec::new(),
                    cursor,
                    truncated: false,
                });
            }
            let buffered: Vec<WatchEvent> = state
                .events
                .iter()
                .filter(|e| e.seq > cursor)
                .copied()
                .collect();
            if !buffered.is_empty() {
                let new_cursor = buffered.last().map_or(cursor, |e| e.seq);
                let truncated = lost(&state, cursor);
                return Ok(WatchOutcome {
                    truncated,
                    events: buffered,
                    cursor: new_cursor,
                });
            }
            let now = Instant::now();
            if state.pending.is_empty() {
                let Some(remaining) = deadline.checked_duration_since(now) else {
                    let truncated = lost(&state, cursor);
                    return Ok(WatchOutcome {
                        events: Vec::new(),
                        cursor,
                        truncated,
                    });
                };
                let _ = self.shared.cv.wait_for(&mut state, remaining);
                continue;
            }
            let first = state.first_pending.unwrap_or(now);
            let last = state.last_pending.unwrap_or(now);
            let due = (last + DEBOUNCE).min(first + MAX_WAIT);
            if now >= due {
                let events = emit(&mut state, now_ms());
                let new_cursor = events.last().map_or(cursor, |e| e.seq);
                let truncated = lost(&state, cursor);
                return Ok(WatchOutcome {
                    truncated,
                    events,
                    cursor: new_cursor,
                });
            }
            let until = due.min(deadline);
            if until <= now {
                return Ok(WatchOutcome {
                    events: Vec::new(),
                    cursor,
                    truncated: false,
                });
            }
            let _ = self.shared.cv.wait_for(&mut state, until - now);
        }
    }

    /// Number of buffered events and the newest `seq`.
    pub fn stats(&self) -> (usize, u64) {
        let state = self.shared.state.lock();
        (state.events.len(), state.newest)
    }

    /// Bursts seen so far (emitted or pending); changes on every raw repository event.
    pub fn changes(&self) -> u64 {
        self.shared.state.lock().changes
    }
}

impl Drop for Watcher {
    fn drop(&mut self) {
        self.shared.state.lock().closed = true;
        self.shared.cv.notify_all();
        self.watcher = None;
    }
}

/// Whether events after `cursor` were dropped from the buffer.
fn lost(state: &State, cursor: u64) -> bool {
    state.oldest > cursor.saturating_add(1) && state.newest > cursor
}

/// Turns the pending kinds into events (one per kind, in order) and buffers them.
fn emit(state: &mut State, at_ms: u64) -> Vec<WatchEvent> {
    let State {
        pending,
        next_seq,
        events,
        ..
    } = state;
    let emitted: Vec<WatchEvent> = pending
        .iter()
        .map(|&kind| {
            *next_seq += 1;
            WatchEvent {
                kind,
                seq: *next_seq,
                at_ms,
            }
        })
        .collect();
    for event in &emitted {
        events.push_back(*event);
        while events.len() > BUFFER {
            events.pop_front();
        }
    }
    if let Some(front) = events.front() {
        state.oldest = front.seq;
    }
    if let Some(last) = emitted.last() {
        state.newest = last.seq;
    }
    pending.clear();
    state.first_pending = None;
    state.last_pending = None;
    emitted
}

impl Watcher {
    /// Emits the pending burst at once (tests: the debounce would otherwise cost 300 ms).
    #[cfg(test)]
    fn settle(&self) -> Vec<WatchEvent> {
        let mut state = self.shared.state.lock();
        emit(&mut state, now_ms())
    }

    /// Records raw kinds (tests).
    #[cfg(test)]
    fn mark(&self, kinds: &[EventKind]) {
        mark(&self.shared, kinds);
    }
}

/// A git dir and work tree that are plain directories (tests: no git process, no stray events).
#[cfg(test)]
fn plain_repo() -> (tempfile::TempDir, std::path::PathBuf, std::path::PathBuf) {
    let dir = tempfile::tempdir_in(std::env::temp_dir()).unwrap();
    let workdir = dir.path().join("r");
    let git_dir = workdir.join(".git");
    std::fs::create_dir_all(&git_dir).unwrap();
    std::fs::write(git_dir.join("HEAD"), "ref: refs/heads/main\n").unwrap();
    (dir, git_dir, workdir)
}

fn mark(shared: &Shared, kinds: &[EventKind]) {
    let mut state = shared.state.lock();
    let now = Instant::now();
    state.changes += 1;
    state.pending.extend(kinds);
    if state.first_pending.is_none() {
        state.first_pending = Some(now);
    }
    state.last_pending = Some(now);
    shared.cv.notify_all();
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn repo_parts() -> (PathBuf, Option<PathBuf>) {
        (PathBuf::from("/r/.git"), Some(PathBuf::from("/r")))
    }

    #[test]
    fn linked_worktree_common_dir() {
        let kind = |p: &str| {
            classify(
                Path::new("/m/.git/worktrees/wt"),
                Path::new("/m/.git"),
                Some(Path::new("/m/wt")),
                Path::new(p),
            )
        };
        assert_eq!(kind("/m/.git/refs/heads/topic"), Some(EventKind::Refs));
        assert_eq!(
            kind("/m/.git/refs/remotes/origin/main"),
            Some(EventKind::Refs)
        );
        assert_eq!(kind("/m/.git/packed-refs"), Some(EventKind::Refs));
        assert_eq!(
            kind("/m/.git/HEAD"),
            Some(EventKind::Refs),
            "the main work tree's HEAD"
        );
        assert_eq!(kind("/m/.git/config"), Some(EventKind::Config));
        assert_eq!(kind("/m/.git/objects/ab/cdef"), None);
        assert_eq!(kind("/m/.git/worktrees/wt/HEAD"), Some(EventKind::Head));
        assert_eq!(kind("/m/.git/worktrees/wt/index"), Some(EventKind::Index));
        assert_eq!(kind("/m/wt/src/main.rs"), Some(EventKind::Workdir));
        assert_eq!(
            kind("/m/src/main.rs"),
            None,
            "the main work tree is not ours"
        );
    }

    #[test]
    fn ignore_rules() {
        let (git, work) = repo_parts();
        let kind = |p: &str| classify(&git, &git, work.as_deref(), Path::new(p));
        assert_eq!(kind("/r/.git/objects/ab/cdef"), None);
        assert_eq!(kind("/r/.git/lfs/x"), None);
        assert_eq!(kind("/r/.git/fsmonitor--daemon.ipc"), None);
        assert_eq!(kind("/r/.git/HEAD"), Some(EventKind::Head));
        assert_eq!(kind("/r/.git/index"), Some(EventKind::Index));
        assert_eq!(kind("/r/.git/refs/heads/main"), Some(EventKind::Refs));
        assert_eq!(kind("/r/.git/packed-refs"), Some(EventKind::Refs));
        assert_eq!(kind("/r/.git/config"), Some(EventKind::Config));
        assert_eq!(kind("/r/src/main.rs"), Some(EventKind::Workdir));
        assert_eq!(kind("/elsewhere"), None);
    }

    #[test]
    fn buffer_is_capped_and_reports_truncation() {
        let (_dir, git_dir, workdir) = plain_repo();
        let watcher = Watcher::start_paths(&git_dir, &git_dir, Some(&workdir)).unwrap();
        std::thread::sleep(Duration::from_millis(50));
        assert!(
            watcher
                .watch(0, Duration::ZERO, &AtomicBool::new(false))
                .unwrap()
                .events
                .is_empty()
        );
        for i in 0..300u64 {
            watcher.mark(&[EventKind::Refs]);
            let events = watcher.settle();
            assert_eq!(events.len(), 1);
            assert_eq!(events[0].seq, i + 1);
        }
        assert_eq!(watcher.stats(), (BUFFER, 300));
        let all = watcher
            .watch(0, Duration::ZERO, &AtomicBool::new(false))
            .unwrap();
        assert_eq!(all.events.len(), BUFFER);
        assert!(all.truncated, "44 events were dropped");
        assert_eq!(all.cursor, 300);
        assert_eq!(all.events[0].seq, 45);
        let none = watcher
            .watch(300, Duration::ZERO, &AtomicBool::new(false))
            .unwrap();
        assert!(none.events.is_empty());
        assert!(!none.truncated);
        let tail = watcher
            .watch(299, Duration::ZERO, &AtomicBool::new(false))
            .unwrap();
        assert_eq!(tail.events.len(), 1);
        assert!(!tail.truncated);
    }

    #[test]
    fn debounce_waits_for_quiet_time() {
        let (_dir, git_dir, workdir) = plain_repo();
        let watcher = Watcher::start_paths(&git_dir, &git_dir, Some(&workdir)).unwrap();
        std::thread::sleep(Duration::from_millis(50));
        watcher.settle();
        let cursor = watcher.stats().1;
        let flag = AtomicBool::new(false);
        let started = Instant::now();
        watcher.mark(&[EventKind::Index]);
        let none = watcher
            .watch(cursor, Duration::from_millis(100), &flag)
            .unwrap();
        assert!(
            none.events.is_empty(),
            "100 ms is inside the 300 ms debounce"
        );
        assert!(started.elapsed() >= Duration::from_millis(100));
        let some = watcher
            .watch(cursor, Duration::from_secs(5), &flag)
            .unwrap();
        assert_eq!(some.events.len(), 1);
        assert_eq!(some.events[0].kind, EventKind::Index);
        assert!(
            started.elapsed() >= DEBOUNCE,
            "emitted only after the quiet time"
        );
        assert!(started.elapsed() < DEBOUNCE + Duration::from_millis(200));
        let again = watcher.watch(cursor, Duration::ZERO, &flag).unwrap();
        assert_eq!(again.events.len(), 1, "already emitted: returned at once");
        let cancelled = AtomicBool::new(true);
        assert_eq!(
            watcher
                .watch(0, Duration::from_secs(5), &cancelled)
                .unwrap_err()
                .code,
            scode_proto::ErrorCode::Cancelled
        );
    }

    #[test]
    fn bare_repository_has_no_workdir() {
        let git = std::path::PathBuf::from("/b.git");
        assert_eq!(
            classify(&git, &git, None, Path::new("/b.git/HEAD")),
            Some(EventKind::Head)
        );
        assert_eq!(
            classify(&git, &git, None, Path::new("/b.git/MERGE_HEAD")),
            Some(EventKind::Refs)
        );
        assert_eq!(classify(&git, &git, None, Path::new("/elsewhere")), None);
    }
}
