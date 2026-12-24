//! The `scode-ipc/v1` operations of the git panel over one optional open repository.
//!
//! | op | params | result |
//! |---|---|---|
//! | `open` | `{ root, trusted? }` | `{ root, workdir, commonDir, gitDir, head: { oid, symbolicRef }, branch, upstream?, detached, bare, shallow, gitVersion, trusted }`; untrusted: described by gix only, `gitVersion: null` |
//! | `status` (wire `{"custom":"status"}`) | `{ cursor?: 0, limit?: 500 (≤ 5 000) }` (`git status` runs for `cursor` 0 only; later pages slice that snapshot) | `{ branch, upstream: { ahead, behind }, staged, unstaged, untracked, conflicted, counts: { staged, unstaged, untracked, conflicted }, len, next, truncated }` |
//! | `log` | `{ limit?: 100 (≤ 1 000), cursor?: 0 }` | `{ commits: [{ oid, parents, author, email, time, subject, refs }], len, next }` |
//! | `diff` | `{ path?, staged?, cursor?: 0, limit?: 500 }` | `{ files: [{ path, status, from?, additions?, deletions?, binary, similarity? }], total, len, next }` |
//! | `diff_text` | `{ path, staged?, maxBytes?: 256 KiB (≤ 1 MiB) }` | `{ path, staged, binary, truncated, len, sizeBytes, patch }` (`patch` UTF-8 lossy, empty when binary; a result over the header cap rides in the frame payload as JSON) |
//! | `branches` | `{}` | `{ branches: [{ name, oid, upstream?, isHead, worktree? }] }` |
//! | `remotes` | `{}` | `{ remotes: [{ name, fetch?, push? }] }` |
//! | `watch` | `{ cursor?: 0, maxWaitMs?: 25 000 (≤ 25 000) }` | `{ events: [{ kind, seq, at_ms }], cursor, truncated }` |
//! | `status` (probe) | `{}` | `{ open, root?, gitVersion?, threads, gitRuns, watch: { buffered, seq }, memo }` |
//! | `close` | `{}` | `{}` |
//!
//! The 64 KiB header cap of `scode-ipc/v1` pages every list: a page stops at `limit` items or
//! at [`HEADER_BUDGET`] of JSON, whichever comes first, and `next` is the cursor of the rest.
//! All lists are paged by position; `watch` by `seq`.
//!
//! Trust gate (C1): a repository's config names programs (`filter.<driver>.*`, `gpg.program`,
//! `core.fsmonitor`); so until the host sends `open { root, trusted: true }` no `git` is
//! spawned at all and every op below that runs `git` answers `E_PERMISSION`. Once trusted,
//! each invocation still passes `-c log.showSignature=false` and blanks every configured
//! filter command ([`crate::git::Git::filter_keys`]): defence in depth, verified by test.
//!
//! `why:` one worker thread (the host crate's `child::run_concurrent`): a long-poll `watch`
//! blocks it for up to `maxWaitMs`, so the host asks `status` between polls, and `cancel`
//! interrupts a pending `watch`. The only memo is [`BoundedMemo`] (≤ 64 entries, a struct
//! field, dropped on `close`); nothing in this crate is a process-wide cache.

use std::collections::VecDeque;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::time::Duration;

use scode_proto::{ErrorCode, ScodeError, ScodeResult};
use scode_service::child::{Answer, CancelHook, Dispatch};
use scode_service::ipc::{Op, Request};
use serde::Serialize;
use serde_json::{Value, json};

use crate::diff::{self, DEFAULT_MAX_BYTES, MAX_BYTES};
use crate::git::Git;
use crate::log;
use crate::model::{Commit, StatusParse};
use crate::parse::{parse_branches, parse_remotes};
use crate::repo::{self, OpenInfo, Repo};
use crate::status;
use crate::watch::{MAX_WATCH_WAIT, WatchOutcome, Watcher};

/// Serialized JSON a page may hold (under the 64 KiB header cap).
pub const HEADER_BUDGET: usize = 60 * 1024;
/// Default and maximum `limit` of `log`.
pub const DEFAULT_LOG_LIMIT: u64 = 100;
/// Maximum commits per `log` page.
pub const MAX_LOG_LIMIT: u64 = 1_000;
/// Default and maximum `limit` of the list ops.
pub const DEFAULT_LIMIT: u64 = 500;
/// Maximum items per list page.
pub const MAX_LIMIT: u64 = 5_000;
/// Entries of the one memo.
pub const MEMO_CAP: usize = 64;

/// A first-in-first-out memo with a fixed cap; every entry lives in this struct only.
#[derive(Debug)]
pub struct BoundedMemo<K, V> {
    cap: usize,
    entries: VecDeque<(K, V)>,
}

impl<K: PartialEq, V> BoundedMemo<K, V> {
    /// A memo holding at most `cap` entries (`0` disables it).
    #[must_use]
    pub fn new(cap: usize) -> Self {
        Self {
            cap,
            entries: VecDeque::new(),
        }
    }

    /// The stored value of `key`.
    #[must_use]
    pub fn get(&self, key: &K) -> Option<&V> {
        self.entries.iter().find(|(k, _)| k == key).map(|(_, v)| v)
    }

    /// Stores `value`; the oldest entry leaves when the cap is reached.
    pub fn insert(&mut self, key: K, value: V) {
        if self.cap == 0 {
            return;
        }
        self.entries.retain(|(k, _)| k != &key);
        if self.entries.len() >= self.cap {
            self.entries.pop_front();
        }
        self.entries.push_back((key, value));
    }

    /// Entries held.
    #[must_use]
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Whether empty.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Drops every entry.
    pub fn clear(&mut self) {
        self.entries.clear();
    }
}

/// One open panel.
pub struct Opened {
    repo: Repo,
    info: OpenInfo,
    watcher: Watcher,
    git: Git,
    trusted: bool,
    status_snapshot: Option<StatusParse>,
    log_memo: BoundedMemo<(String, u64, u64, u64), Vec<Commit>>,
}

/// State of the service: at most one repository open at a time.
#[derive(Default)]
pub struct GitService {
    opened: Option<Opened>,
    hook: Option<CancelHook>,
}

impl GitService {
    /// A service with nothing open.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            opened: None,
            hook: None,
        }
    }

    /// Opens `root` (replacing any repository opened before).
    pub fn open(&mut self, params: &Value) -> ScodeResult<Value> {
        let root =
            str_param(params, "root").ok_or_else(|| param_error("open: root missing", "root"))?;
        if root.is_empty() {
            return Err(param_error("open: root empty", "root"));
        }
        let trusted = bool_param(params, "trusted")?.unwrap_or(false);
        let root_path = std::path::PathBuf::from(root);
        let git = Git::new(&root_path);
        let (repo, info) = repo::open_with(&root_path, trusted, trusted.then_some(&git))?;
        let mut git = git.with_root(repo.git_dir_or_root());
        if trusted {
            let keys = git.filter_keys()?;
            git = git.with_overrides(keys);
        }
        let watcher = Watcher::start(&repo)?;
        self.opened = Some(Opened {
            repo,
            info,
            watcher,
            git,
            trusted,
            status_snapshot: None,
            log_memo: BoundedMemo::new(MEMO_CAP),
        });
        self.opened
            .as_ref()
            .map(|o| serde_json::to_value(&o.info).expect("serializable"))
            .ok_or_else(no_open)
    }

    fn opened(&self) -> ScodeResult<&Opened> {
        self.opened.as_ref().ok_or_else(no_open)
    }

    fn opened_mut(&mut self) -> ScodeResult<&mut Opened> {
        self.opened.as_mut().ok_or_else(no_open)
    }

    /// The open panel, when the host trusts it: the only state `git` may run in.
    fn trusted_mut(&mut self) -> ScodeResult<&mut Opened> {
        let opened = self.opened_mut()?;
        if !opened.trusted {
            return Err(ScodeError::new(ErrorCode::Permission, "repository not trusted").with_detail(
                "no git runs in an untrusted folder: send open { root, trusted: true } once the user trusts it",
            ));
        }
        Ok(opened)
    }

    /// Porcelain v2 status, paged by position over `staged ++ unstaged ++ untracked ++ conflicted`.
    /// `git status` runs for the first page only (`cursor` 0 or absent), which also replaces
    /// the snapshot of this open panel; the following pages are slices of that snapshot, so
    /// 100 000 changes cost one `git status`, not one per page (and pages never shift under
    /// a change made while paging).
    pub fn status(&mut self, params: &Value) -> ScodeResult<Value> {
        let opened = self.trusted_mut()?;
        let cursor = u64_param(params, "cursor")?.unwrap_or(0);
        let limit = u64_param(params, "limit")?
            .unwrap_or(DEFAULT_LIMIT)
            .min(MAX_LIMIT);
        let skip =
            usize::try_from(cursor).map_err(|_| param_error("cursor out of range", "cursor"))?;
        let limit_us =
            usize::try_from(limit).map_err(|_| param_error("limit out of range", "limit"))?;
        let parsed = match opened.status_snapshot.take() {
            Some(snapshot) if cursor > 0 => snapshot,
            _ => status::status(&opened.git)?,
        };
        let page = status_page(&parsed, skip, limit_us.saturating_add(1));
        let total = page.total;
        opened.status_snapshot = Some(parsed);
        let snapshot = opened.status_snapshot.as_ref().expect("just stored");
        let branch = &snapshot.branch;
        let counts = json!({
            "staged": snapshot.staged.len(),
            "unstaged": snapshot.unstaged.len(),
            "untracked": snapshot.untracked.len(),
            "conflicted": snapshot.conflicted.len(),
        });
        let mut more = page.items.len() > limit_us;
        let mut lists = (Vec::new(), Vec::new(), Vec::new(), Vec::new());
        let mut used = 0usize;
        for (item, side) in page.items.into_iter().take(limit_us) {
            let cost = item.to_string().len() + 1;
            if used + cost > HEADER_BUDGET && page_len(&lists.0, &lists.1, &lists.2, &lists.3) > 0 {
                more = true;
                break;
            }
            used += cost;
            match side {
                Side::Staged => lists.0.push(item),
                Side::Unstaged => lists.1.push(item),
                Side::Untracked => lists.2.push(item),
                Side::Conflicted => lists.3.push(item),
            }
        }
        let (staged, unstaged, untracked, conflicted) = lists;
        let kept = u64::try_from(page_len(&staged, &unstaged, &untracked, &conflicted))
            .unwrap_or(u64::MAX);
        let next = more.then_some(cursor + kept);
        Ok(json!({
            "branch": branch.head,
            "oid": branch.oid,
            "upstream": branch.upstream,
            "ahead": branch.ahead,
            "behind": branch.behind,
            "stash": branch.stash,
            "staged": staged,
            "unstaged": unstaged,
            "untracked": untracked,
            "conflicted": conflicted,
            "counts": counts,
            "total": total,
            "len": kept,
            "next": next,
        }))
    }

    /// `git log`, paged by skip cursor, memoized in a capped memo keyed on the HEAD resolved
    /// for this call plus the watcher's change counter (refs and index moved), so a commit,
    /// checkout or fetch never leaves a page seen before stale.
    pub fn log(&mut self, params: &Value) -> ScodeResult<Value> {
        let opened = self.trusted_mut()?;
        let cursor = u64_param(params, "cursor")?.unwrap_or(0);
        let limit = u64_param(params, "limit")?
            .unwrap_or(DEFAULT_LOG_LIMIT)
            .min(MAX_LOG_LIMIT);
        let head = opened
            .repo
            .gix
            .head_id()
            .map(|id| id.to_string())
            .unwrap_or_default();
        let key = (head, opened.watcher.changes(), cursor, limit);
        let cached = opened.log_memo.get(&key).cloned();
        let fetched: Vec<Commit> = match cached {
            Some(commits) => commits,
            None => {
                let commits = log::log(&opened.git, cursor, limit + 1)?;
                opened.log_memo.insert(key, commits.clone());
                commits
            }
        };
        let values: Vec<Value> = fetched
            .iter()
            .map(|c| serde_json::to_value(c).expect("serializable"))
            .collect();
        let (page, next) = take_page(values, cursor, limit);
        Ok(json!({ "commits": page, "len": page.len(), "next": next }))
    }

    /// Changed files of the working-tree or staged diff.
    pub fn diff(&mut self, params: &Value) -> ScodeResult<Value> {
        let opened = self.trusted_mut()?;
        let staged = bool_param(params, "staged")?.unwrap_or(false);
        let path = str_param(params, "path");
        let cursor = u64_param(params, "cursor")?.unwrap_or(0);
        let limit = u64_param(params, "limit")?
            .unwrap_or(DEFAULT_LIMIT)
            .min(MAX_LIMIT);
        let base = if staged {
            Some(opened.repo.staged_base()?)
        } else {
            None
        };
        let files = diff::diff(&opened.git, base.as_deref(), staged, path)?;
        let total = files.len() as u64;
        let page: Vec<Value> = diff::to_value(&files)
            .into_iter()
            .skip(
                usize::try_from(cursor)
                    .map_err(|_| param_error("cursor out of range", "cursor"))?,
            )
            .take(
                usize::try_from(limit.saturating_add(1))
                    .map_err(|_| param_error("limit out of range", "limit"))?,
            )
            .collect();
        let (page, next) = take_page(page, cursor, limit);
        Ok(json!({ "files": page, "total": total, "len": page.len(), "next": next }))
    }

    /// The patch of one file as `result.patch`.
    pub fn diff_text(&mut self, params: &Value) -> ScodeResult<Answer> {
        let opened = self.trusted_mut()?;
        let path = str_param(params, "path")
            .ok_or_else(|| param_error("diff_text: path missing", "path"))?;
        let staged = bool_param(params, "staged")?.unwrap_or(false);
        let max_bytes = u64_param(params, "maxBytes")?.unwrap_or(DEFAULT_MAX_BYTES);
        if max_bytes > MAX_BYTES {
            return Err(param_error(
                "maxBytes too large",
                format!("{max_bytes} > {MAX_BYTES}"),
            ));
        }
        let base = if staged {
            Some(opened.repo.staged_base()?)
        } else {
            None
        };
        let root = opened.repo.workdir.as_deref().unwrap_or(&opened.repo.root);
        let head_blob = || format!("HEAD:{path}");
        let size = if staged {
            diff::blob_size(&opened.git, &format!(":{path}"))
                .or_else(|| diff::blob_size(&opened.git, &head_blob()))
        } else {
            diff::worktree_size(root, path).or_else(|| diff::blob_size(&opened.git, &head_blob()))
        };
        diff::diff_text(&opened.git, base.as_deref(), staged, path, max_bytes, size)
    }

    /// Local branches.
    pub fn branches(&mut self) -> ScodeResult<Value> {
        let opened = self.trusted_mut()?;
        let out = opened.git.text(&[
            "for-each-ref",
            "--format=%(refname:short)%00%(objectname)%00%(upstream:short)%00%(HEAD)%00%(worktreepath)%00",
            "refs/heads",
        ])?;
        let branches: Vec<Value> = parse_branches(&out)
            .iter()
            .map(|b| serde_json::to_value(b).expect("serializable"))
            .collect();
        Ok(json!({ "branches": branches, "total": branches.len() }))
    }

    /// Remotes.
    pub fn remotes(&mut self) -> ScodeResult<Value> {
        let opened = self.trusted_mut()?;
        let out = opened.git.text(&["remote", "-v"])?;
        let remotes: Vec<Value> = parse_remotes(&out)
            .iter()
            .map(|r| serde_json::to_value(r).expect("serializable"))
            .collect();
        Ok(json!({ "remotes": remotes, "total": remotes.len() }))
    }

    /// Long-poll of the watcher; `cancel` interrupts it.
    pub fn watch(&mut self, request: &Request) -> ScodeResult<Value> {
        let params = &request.params;
        let cursor = u64_param(params, "cursor")?.unwrap_or(0);
        let wait = Duration::from_millis(
            u64_param(params, "maxWaitMs")?
                .unwrap_or(MAX_WATCH_WAIT.as_millis() as u64)
                .min(MAX_WATCH_WAIT.as_millis() as u64),
        );
        let opened = self.opened()?;
        let cancelled = Arc::new(AtomicBool::new(false));
        let _tracked = self.hook.as_ref().map(|hook| {
            hook.track(
                request.generation,
                opened.watcher.interrupter(cancelled.clone()),
            )
        });
        let outcome = opened.watcher.watch(cursor, wait, &cancelled)?;
        let WatchOutcome {
            events,
            cursor,
            truncated,
        } = outcome;
        Ok(json!({ "events": events, "cursor": cursor, "truncated": truncated }))
    }

    /// Service probe.
    pub fn info(&self) -> Value {
        let opened = self.opened.as_ref();
        let (buffered, seq) = opened.map_or((0, 0), |o| o.watcher.stats());
        json!({
            "open": opened.is_some(),
            "root": opened.map(|o| o.info.root.clone()),
            "gitVersion": opened.map(|o| o.info.git_version.clone()),
            "gitRuns": opened.map_or(0, |o| o.git.runs()),
            "watch": { "buffered": buffered, "seq": seq },
            "memo": opened.map_or(0, |o| o.log_memo.len()),
            "changes": opened.map_or(0, |o| o.watcher.changes()),
            "threads": thread_count(),
        })
    }

    /// Drops the open repository (and its watcher and memo).
    pub fn close(&mut self) -> Value {
        self.opened = None;
        json!({})
    }

    /// Answers one request.
    pub fn answer(&mut self, request: &Request) -> ScodeResult<Answer> {
        let params = &request.params;
        match &request.op {
            Op::Open => self.open(params).map(Answer::from),
            Op::Custom(op) if op == "status" => self.status(params).map(Answer::from),
            Op::Custom(op) if op == "log" => self.log(params).map(Answer::from),
            Op::Custom(op) if op == "diff" => self.diff(params).map(Answer::from),
            Op::Custom(op) if op == "diff_text" => self.diff_text(params),
            Op::Custom(op) if op == "branches" => self.branches().map(Answer::from),
            Op::Custom(op) if op == "remotes" => self.remotes().map(Answer::from),
            Op::Custom(op) if op == "watch" => self.watch(request).map(Answer::from),
            Op::Status => Ok(Answer::from(self.info())),
            Op::Close => Ok(Answer::from(self.close())),
            other => Err(ScodeError::new(
                ErrorCode::Unsupported,
                format!("scode-git: unsupported op {other:?}"),
            )),
        }
    }
}

impl Dispatch for GitService {
    fn call(&mut self, request: &Request) -> ScodeResult<Answer> {
        self.answer(request)
    }

    fn set_cancel_hook(&mut self, hook: CancelHook) {
        self.hook = Some(hook);
    }
}

fn no_open() -> ScodeError {
    ScodeError::new(ErrorCode::Parse, "no repository open").with_detail("send open first")
}

fn param_error(message: impl Into<String>, detail: impl Into<String>) -> ScodeError {
    ScodeError::new(ErrorCode::Parse, message).with_detail(detail)
}

fn str_param<'a>(params: &'a Value, key: &str) -> Option<&'a str> {
    params.get(key).and_then(Value::as_str)
}

fn bool_param(params: &Value, key: &str) -> ScodeResult<Option<bool>> {
    match params.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Bool(b)) => Ok(Some(*b)),
        Some(other) => Err(param_error(
            format!("{key}: not a boolean"),
            other.to_string(),
        )),
    }
}

fn u64_param(params: &Value, key: &str) -> ScodeResult<Option<u64>> {
    match params.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Number(n)) => n.as_u64().map(Some).ok_or_else(|| {
            param_error(format!("{key}: not a non-negative integer"), n.to_string())
        }),
        Some(other) => Err(param_error(
            format!("{key}: not an integer"),
            other.to_string(),
        )),
    }
}

/// Items `skip..skip + take` of `staged ++ unstaged ++ untracked ++ conflicted`, with `total`.
struct StatusPage {
    items: Vec<(Value, Side)>,
    total: u64,
}

fn status_page(parsed: &StatusParse, skip: usize, take: usize) -> StatusPage {
    let lists = [
        (&parsed.staged, Side::Staged),
        (&parsed.unstaged, Side::Unstaged),
        (&parsed.untracked, Side::Untracked),
        (&parsed.conflicted, Side::Conflicted),
    ];
    let total: usize = lists.iter().map(|(l, _)| l.len()).sum();
    let mut items = Vec::new();
    let mut start = skip;
    for (list, side) in lists {
        let end = start.saturating_add(take.saturating_sub(items.len()));
        if start < list.len() {
            let hi = end.min(list.len());
            items.extend(list[start..hi].iter().map(|c| (to_value(c), side)));
        }
        start = start.saturating_sub(list.len());
    }
    StatusPage {
        items,
        total: total as u64,
    }
}

/// Cuts `page` (positioned at `cursor`, `limit + 1` items when more exist) to `limit` and
/// to the budget; `next` is the cursor of the rest when anything is left.
fn take_page(page: Vec<Value>, cursor: u64, limit: u64) -> (Vec<Value>, Option<u64>) {
    let mut more = page.len() as u64 > limit;
    let page: Vec<Value> = page.into_iter().take(limit as usize).collect();
    let (kept, budget_more) = fit(page);
    more |= budget_more;
    let next = more.then_some(cursor + kept.len() as u64);
    (kept, next)
}

/// Keeps the head of `page` within [`HEADER_BUDGET`]; returns what was kept and whether
/// anything was left.
fn fit(page: Vec<Value>) -> (Vec<Value>, bool) {
    let mut used = 0usize;
    let mut kept = Vec::with_capacity(page.len());
    let mut more = false;
    for item in page {
        let cost = item.to_string().len() + 1;
        if !kept.is_empty() && used + cost > HEADER_BUDGET {
            more = true;
            break;
        }
        used += cost;
        kept.push(item);
    }
    (kept, more)
}

fn page_len(a: &[Value], b: &[Value], c: &[Value], d: &[Value]) -> usize {
    a.len() + b.len() + c.len() + d.len()
}

#[derive(Clone, Copy)]
enum Side {
    Staged,
    Unstaged,
    Untracked,
    Conflicted,
}

fn to_value<T: Serialize>(value: &T) -> Value {
    serde_json::to_value(value).expect("serializable")
}

/// Number of threads of this process from `/proc/self/task` (`None` when unreadable).
pub fn thread_count() -> Option<usize> {
    std::fs::read_dir("/proc/self/task")
        .ok()?
        .map(|entry| entry.ok())
        .collect::<Option<Vec<_>>>()
        .map(|entries| entries.len())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn memo_is_bounded_and_dropped_with_the_struct() {
        let mut memo = BoundedMemo::new(2);
        memo.insert(1, "a");
        memo.insert(2, "b");
        assert_eq!(memo.get(&1), Some(&"a"));
        memo.insert(3, "c");
        assert_eq!(memo.len(), 2);
        assert_eq!(memo.get(&1), None, "oldest entry evicted");
        assert_eq!(memo.get(&3), Some(&"c"));
        memo.insert(2, "B");
        assert_eq!(memo.len(), 2);
        assert_eq!(memo.get(&2), Some(&"B"));
        memo.clear();
        assert!(memo.is_empty());
        let mut off = BoundedMemo::<u8, u8>::new(0);
        off.insert(1, 1);
        assert!(off.is_empty());
    }

    #[test]
    fn page_fits_the_header_budget() {
        let big = "x".repeat(10_000);
        let page: Vec<Value> = (0..20).map(|i| json!({ "i": i, "t": big })).collect();
        let (kept, more) = fit(page);
        assert!(kept.len() < 20);
        assert!(kept.len() >= 5);
        assert!(more);
        let (kept, more) = fit(vec![json!(1), json!(2)]);
        assert_eq!(kept.len(), 2);
        assert!(!more);
        let (kept, more) = fit(vec![json!({ "t": "x".repeat(HEADER_BUDGET + 10) })]);
        assert_eq!(kept.len(), 1, "a single item always goes through");
        assert!(!more);
    }

    #[test]
    fn no_process_wide_caches_in_src() {
        const ONCE: &str = "Once";
        const LOCK: &str = "Lock";
        const LAZY: &str = "Lazy";
        let lazy_tokens = [
            format!("{ONCE}{LOCK}"),
            format!("{LAZY}{LOCK}"),
            format!("lazy_{}", "static"),
        ];
        const MUTEX: &str = "Mutex";
        let locked_static = format!("{} .*{}", "static", MUTEX);
        let pattern = std::iter::once(locked_static.clone())
            .chain(lazy_tokens.iter().cloned())
            .collect::<Vec<_>>()
            .join("|");
        let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/src");
        let mut found = Vec::new();
        let grep = std::process::Command::new("grep")
            .args(["-rnE", &pattern, "src/"])
            .current_dir(env!("CARGO_MANIFEST_DIR"))
            .output();
        match grep {
            Ok(out) if out.status.code() == Some(0) => {
                found.push(String::from_utf8_lossy(&out.stdout).into_owned());
            }
            Ok(out) if out.status.code() == Some(1) => {}
            _ => {
                for entry in std::fs::read_dir(dir).expect("src") {
                    let path = entry.expect("entry").path();
                    for (i, line) in std::fs::read_to_string(&path)
                        .expect("read")
                        .lines()
                        .enumerate()
                    {
                        let lazy = lazy_tokens.iter().any(|t| line.contains(t.as_str()));
                        let (head, tail) = locked_static.split_once(".*").expect("pattern");
                        let locked = line.contains(head) && line.contains(tail);
                        if lazy || locked {
                            found.push(format!("{}:{}", path.display(), i + 1));
                        }
                    }
                }
            }
        }
        assert!(found.is_empty(), "process-wide caches: {found:?}");
    }
}
