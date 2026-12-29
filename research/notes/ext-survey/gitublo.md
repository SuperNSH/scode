# ext-survey — gitublo (the git-viewer candidate)

| | |
|---|---|
| Status | done (static read; no builds) |
| Owner | gitublo survey agent (pi) → orchestrator t5g |
| Last updated | 2026-12-22 |
| Depends on | `references/gitublo` @ `66e3322` (tag `v0.1.6`, 2026-12-21; `kernoeb/gitublo`), `research/notes/ROOT-CORE-SUMMARY.md` |

Verified = file read in this clone (paths relative to `references/gitublo/`). Assumed = my estimate, not measured here. `cargo metadata --no-deps --offline` was the only cargo command run; no tokei/cloc on the box, line counts are `wc -l`.

## 1. What it is

- A read-only **dashboard of every Git repository on the machine**: one window, project list → worktrees/branches → history → files → character-level diff. Never fetches, stages or refreshes the index (`README.md`, `CLAUDE.md` "Read-only rules").
- The git core is a **separate UI-free crate** `gitublo-core` (`core/`, 6,260 lines in `core/src`, 690 in `core/tests`, 1 example). The NSH UI (`src/`, 13,858 lines) depends only on `core/src/model.rs` types (`CLAUDE.md` Layout).
- Merge requests and pipelines from GitLab/GitHub, GET only, tokens from keychain/env/`glab`/`gh` kept in memory (`core/src/token.rs`).

### Architecture

| Layer | What | Verified |
|---|---|---|
| UI | NSH components (`src/lib.rs` `App`), signals; heavy reads via `blocking(...)` tasks (`src/project.rs:664,756,2033,2068,2120`) | yes |
| Bridge | `tokio` with **`features = ["sync"]` only — no tokio runtime** (`Cargo.toml`); NSH supplies `spawn`, `blocking`, `set_interval`, `set_timeout` (`src/lib.rs:581-587`) | yes |
| Core | `gitublo-core`: in-process **gix** reads + `git` CLI subprocess; `notify` watcher; ureq/rustls forge client | yes |
| Processes | Single process. Threads at rest: `gitublo-loader`, `gitublo-watch`, `gitublo-forge`, `gitublo-details`, `gitublo-commit-index` (`src/data.rs:214`, `core/src/watch.rs:165`, `src/forge.rs:111,117`, `src/search.rs:156`), update worker (`src/update.rs:98`) | yes |
| Plug-in system | None. It is a standalone NSH app (`nsh.json`: `singleInstance`, folder `fileTypes`, GitHub `updater`). | yes |

**libgit2 or git CLI? Neither binding: gix + the CLI, split by cost.** `core/Cargo.toml`: `gix = { version = "0.91.0", default-features = false, features = ["revision", "sha1"] }`. `CLAUDE.md`: "Most reads (history, branches, tags, merge checks) go through gix, which reads files directly." `core/src/gitx.rs:1-2`: "Opening a repository and walking a few hundred commits costs about 2 ms, against 30 ms or more for the same `git` calls."

| Read | How | Path |
|---|---|---|
| log, rev-parse, describe (latest tag), tags, unpushed (`rev_walk` + `with_hidden`), default branch, origin URL, merge-base, `is_ancestor`-like check, linked worktrees, 14-day activity walk, blob at commit | gix in-process, repo opened per call with a 4 MiB object cache (`object_cache_size_if_unset(4 * 1024 * 1024)`, `gitx.rs:31`) | `core/src/gitx.rs`, `core/src/picture.rs` |
| worktree status (`--porcelain=v2 -z --branch --untracked-files=all`), `diff --numstat`, `diff`, `show`, `log --name-only`, `patch-id --stable`, `rev-list --count`, `ls-files --others`, `check-ignore`, `hash-object -t tree --stdin` (id only, no `-w`) | `git` subprocess: `--no-optional-locks -C dir -c core.fsmonitor=false -c core.quotePath=false -c color.ui=false -c gc.auto=0 -c maintenance.auto=false`, env `GIT_OPTIONAL_LOCKS=0 GIT_TERMINAL_PROMPT=0 LC_ALL=C`, `GIT_DIR/GIT_WORK_TREE/GIT_INDEX_FILE` removed | `core/src/git.rs:8-29`, `core/src/status.rs`, `core/src/diff.rs`, `core/src/project.rs` |
| stash count | reads `.git/logs/refs/stash`, counts `\n` with memchr ("avoids a process") | `core/src/project.rs` `stash_count` |

Proof it stays read-only: `core/tests/repos.rs` `project_fields_and_no_writes` snapshots every file under `.git` (path, size, mtime) before/after `load_project` + `working_diff` + `changed_files` and asserts equality.

### How it covers 146 repositories — it does not poll

| Phase | Mechanism | Path |
|---|---|---|
| Launch | `load_cache` shows `projects.json` first (window on screen ~0.5 s), then `data::start` spawns `gitublo-loader` | `src/lib.rs:383-445`, `src/data.rs:195-265` |
| Discover | `discover(roots, depth≤3)`: `symlink_metadata(.git)`; a `.git` **dir** = repo (stop, don't descend), a `.git` **file** = worktree/submodule (skip); skips hidden, `node_modules`, `target`, `vendor`, `Pods`; no symlinks followed; canonicalize + sort + dedup | `core/src/discover.rs` |
| Full scan | `thread::scope` pool, **workers = `available_parallelism()`** ("one thread per project would start hundreds of git processes at once"), atomic index; per repo `load_project`: `git status` spawned first, gix reads meanwhile, one `git status` per linked worktree, numstat only when a tracked file changed ("most repositories are clean, and diff is the slow part") | `core/src/project.rs:35-110,190-230`, `src/data.rs:243-277` |
| After scan | `release_free_memory()` (`malloc_zone_pressure_relief` / `malloc_trim(0)`: "tens of MB of freed pages that the allocator keeps dirty"), then the watcher starts | `src/data.rs:266,598-616` |
| Steady state | **`notify` watcher, event-driven**: FSEvents (recursive; ≤16 roots, else parent folders because "FSEvents allows only about 21 roots per process") / inotify (one non-recursive watch per folder, walked while skipping `IGNORED_DIRS` and `build`/`dist` when `git check-ignore` says so, cached per folder and cleared on each `set_targets`); skips `.git/objects`, `.git/lfs`, `fsmonitor--daemon*`; **debounce 300 ms, max wait 2 s**, one id per burst; a new folder re-walks its watch | `core/src/watch.rs` |
| On change | loader reloads **one** project → `Event::Changed` → UI `merge`/reload; re-watch only if the worktree set moved; `projects.json` rewritten on every change | `src/data.rs:285-360`, `src/lib.rs:833-908` |
| Timers (the only ones) | loader + forge threads `recv_timeout(1 s)` to notice a closed channel; UI `tick` every 30 s; MR refresh every 180 s (network); pipeline every 10 s while the MR panel is open and running; update check every 6 h | `src/data.rs:337`, `src/forge.rs:21,355`, `src/lib.rs:581-587`, `src/mr_panel.rs:22`, `docs/USAGE.md` |

### What it caches

| Cache | Scope / lifetime | Path |
|---|---|---|
| gix object cache, 4 MiB per open | per `gix::open` call (every `log`/`tags`/`unpushed`/`branch_base`/`picture::pair` opens anew); freed with the `Repository` | `core/src/gitx.rs:22-32` |
| `squash_merged_cached`: `(path, branch_tip, default_tip) → bool` | **process-wide `static OnceLock<Mutex<HashMap>>`, never evicted** | `core/src/project.rs:236-252` |
| `repo_names`: `path → (head sha, Arc<map email→full name>)` from the last 2,000 commits | process-wide static, keyed by HEAD, never evicted | `core/src/commits.rs:126-160` |
| `GitIgnored` build-folder answers | per watcher, cleared on each `set_targets` | `core/src/watch.rs:56-92` |
| `Vec<Project>` for all repos (worktrees, `activity[14]`, last commit, tag, sync, stash) | in memory for the whole run; mirrored to `~/.cache/gitublo/projects.json` (`CACHE_VERSION = 3`, ignored when roots differ) | `src/data.rs:384-480,544-596`, `core/src/model.rs` |
| Commit index for ⌘K: 200 commits/project, `IndexedCommit { line: Box<str>, sha: Box<str>, author: Arc<str>, time }` ("146 projects hold about 29,000") | in memory, built after each scan for every project and on new HEAD; `GITUBLO_TIMING=1` logs its KB | `src/search.rs:98-240`, `src/lib.rs` `index_commits` |
| `pipelines`, `pictures`, `visibility` (1 day), `asked_pictures`, `read_open`, `recent-projects` (10), `last-project` | UI signals + files in the cache dir | `src/lib.rs:87-105,679-703`, `src/forge.rs:141-170` |
| Open project details (200 commits, files, patch, tags, unpushed) | component signals loaded with `blocking`; live as long as the screen component (released on close — assumed from NSH component semantics) | `src/project.rs:655-700` |
| Tokens | memory only, never on disk, `Debug` redacts | `core/src/token.rs` |

## 2. Candidates

Heavy deps of `gitublo-core` (`core/Cargo.toml`): `gix 0.91` (45 `gix-*` entries in the workspace `Cargo.lock`; the subset built without defaults is not verified), `image 0.25` (png/jpeg/gif/webp), `notify 9.0.0`, `chrono` (clock, std), `ureq 3.5` + `rustls 0.23` (`aws_lc_rs` → C build `aws-lc-sys 0.47`), `keyring 4.2` (Linux: `zbus 5.19`, `secret-service 5.2`), `memchr`, `serde`, `serde_json`, `sha2`. License: `MIT OR Apache-2.0` (`LICENSE-MIT`, `LICENSE-APACHE`, `Cargo.toml`). `publish = false` ⇒ "ADOPT" means vendoring the files, not a crates.io dependency.

| # | candidate | what it does | code paths (verified) | kind | heavy deps | idle MiB / in-use MiB / in-use CPU | effort | license | verdict |
|---|---|---|---|---|---|---|---|---|---|
| 1 | Read-only `git` runner | one `Command` builder with the lock/fsmonitor/gc/env scrub; `run`, `run_stdin` (writer thread against pipe deadlock), `try_run` | `core/src/git.rs` | CORE-CRATE | none (needs `git` on PATH) | 0 / ~0 / one process per call | S | MIT OR Apache-2.0 | **ADOPT** — why: 85 lines, the exact discipline scode's own git calls need; test in `core/tests/repos.rs` proves `.git` untouched. |
| 2 | `discover` + `repository_of` | finds main worktrees to a depth, resolves worktree/`.git` folder to the main repo, skips submodule/bare | `core/src/discover.rs` | CORE-CRATE | none | 0 / ~0 / fs stats only | S | MIT OR Apache-2.0 | **ADOPT** — why: 121 lines, std only, tested; replaces a startup scan with a cheap walk on demand. |
| 3 | `gitx` in-process reads | log (time-ordered walk, limit), `tags`, `unpushed`, `latest_tag` (describe), `default_branch`, `merge_info`, `linked_worktrees`, `commit_times_since`, `newest_tip` | `core/src/gitx.rs` | CORE-CRATE | gix 0.91 (`revision`, `sha1`) | 0 / 4 MiB object cache per open + gix heap (5–15 MiB assumed) / ~2 ms per open+walk (quoted) | M | MIT OR Apache-2.0 | **ADAPT** — why: scode has no gix yet (checked `crates/*/Cargo.toml`: none); take the functions, open the repo once per panel instead of per call, bound the cache. |
| 4 | Status porcelain v2 + numstat parsers | `parse_status` (records `1`,`2`,`u`,`?`, `# branch.*`), `xy_status`, numstat split, empty-tree base, untracked line count (≤2 MiB, binary = NUL in first 8000 B) | `core/src/status.rs` | CORE-CRATE | memchr | 0 / ~0 / parse only | S | MIT OR Apache-2.0 | **ADOPT** — why: pure, unit-tested, 150 lines; the CLI stays the source of truth for worktree state. |
| 5 | Patch and file-list parsers | `split_patch` (per-file ranges in one patch), `join_files` (`--name-status -z` + `--numstat -z`, renames), `quote_path`, `untracked_patch`, `working_diff` | `core/src/diff.rs` | CORE-CRATE | git CLI | 0 / patch size / parse only | S | MIT OR Apache-2.0 | **ADOPT** — why: zero-dep parsers with tests; feeds scode-doc's diff view without a second diff engine. |
| 6 | Commit metadata | `parse_conventional` (`type(scope)!: subject`), `co_author_entries`, `unify_names`, `full_names` (noreply addresses kept apart) | `core/src/commits.rs` | CORE-CRATE | gix (for `repo_names`) | 0 / ~0 / parse only | S | MIT OR Apache-2.0 | **ADOPT** — why: pure functions, 5 tests; drop the 2,000-commit `repo_names` walk or make it lazy. |
| 7 | One-repo aggregate + parallel scan | `load_project_with` (status first, gix meanwhile, worktrees, activity, stash, tag, sync), `scan`, `load_all` pool, `display_name` from origin | `core/src/project.rs` | CORE-CRATE | gix + git CLI + chrono | 0 / (68−41) MB over 138 repos ≈ 0.2 MB/repo (derived, assumed) / full scan ~2 s wall on M1 Pro (quoted) | M | MIT OR Apache-2.0 | **ADAPT** — why: this is the git viewer; cut `chrono::Local` per-call cost, bound the static caches, run only while the panel is open. |
| 8 | Merged-branch detection | `merge_info` (gix merge-base + first-parent-line walk) and `squash_merged` (file-name prefilter over 300 commits, then `git patch-id --stable`) with the tip-keyed cache | `core/src/gitx.rs:225-262`, `core/src/project.rs:236-330` | CORE-CRATE | gix + git CLI (≤5 processes on first ask) | 0 / cache grows with tips (unbounded) / "up to 200 ms on big branches" then cached (quoted) | M | MIT OR Apache-2.0 | **ADAPT** — why: the "worktree already merged" mark is the feature agents need; run it off the scan path, cap the cache. |
| 9 | Repository watcher | per-repo change reporting with debounce, ignore rules, macOS root limit workaround, Linux per-folder inotify | `core/src/watch.rs` | CORE-CRATE | notify 9.0.0 (scode pins 9.0.0-rc.8) | 1 thread + kqueue/inotify fds / ~0 / wake-ups only on events; `git check-ignore` per new build dir (assumed < 0.1 % idle) | M | MIT OR Apache-2.0 | **ADAPT** — why: event-driven is exactly the "no polling" rule; replace `check-ignore` with scode-index's ignore index; create it on panel open, drop it on close (`Drop` sends `Stop`). |
| 10 | `BigFile` strided line index | positioned reads (no mmap: "another program may truncate"), checkpoint every 64 lines, 64 KiB line cap, 256 KiB chunks, truncation-safe | `core/src/bigfile.rs`, `core/tests/bigfile_memory.rs` | CORE-CRATE | memchr | 0 / 200 MB file ≈ 1 MB (quoted); test asserts peak heap < 8 MiB / ~0.5 s per 200 MB (quoted) | S | MIT OR Apache-2.0 | **ADAPT** — why: log-viewer use case scode-doc's rope does not cover; keep the test's counting-allocator shape in scode-bench. |
| 11 | Remote URL parser + `Hosts` | ssh/scp-like/https forms → host, path, web URL, kind; self-hosted host lists | `core/src/remote.rs` | CORE-CRATE | none | 0 / ~0 / parse only | S | MIT OR Apache-2.0 | **ADOPT** — why: 150 lines, 2 test modules, ports/IPv6/forks handled. |
| 12 | Image old/new blob extraction | `image_pair`/`new_version` for Working/Commit/Range via gix tree lookup, 64 MiB cap, `decode_picture` with `image::Limits` 1 GiB | `core/src/picture.rs` | CORE-CRATE (feeds an image-viewer extension) | gix + `image` | 0 / decoded RGBA (w·h·4) / decode on demand | S | MIT OR Apache-2.0 | **ADAPT** — why: take the blob extraction; the `image` decode belongs to the image-viewer extension process, not the git viewer. |
| 13 | Forge client (MRs, pipelines, jobs, visibility) | `Api` trait with `Fixture` (file-backed) and `Http` (ureq, platform verifier, https-only, 10 s timeout, 401 → forget token), endpoints for GitLab v4 / GitHub, `merge_requests` with pipelines | `core/src/forge.rs`, `core/src/http.rs`, `core/src/token.rs` | EXTENSION-PROCESS | ureq + rustls + aws-lc-sys (C) + keyring (zbus/secret-service) | 0 when the MR panel is closed / TLS + keyring libs 10–20 MiB assumed / network-bound, 5 workers | L | MIT OR Apache-2.0 | **ADAPT** — why: good protocol knowledge and the `Fixture` test seam, but a C crypto build and a D-Bus keyring must not enter the IDE; ship as its own process if at all. |
| 14 | Avatars | fetch per email from forge/GitHub-by-email/Gravatar, FNV file names, 7-day missing marks, resample with `image` | `core/src/avatar.rs`, `core/src/forge.rs` (`gitlab_avatar`, `github_avatars`) | EXTENSION-PROCESS | network + image | 0 / disk PNG cache / network | M | MIT OR Apache-2.0 | **SKIP** — why: sends emails or their hash to third parties (`docs/USAGE.md` Profile pictures), no value for an IDE at 0 MiB. |
| 15 | Launch cache + list merge | `projects.json` (version, roots match), `CacheStore` atomic tmp+rename writes, `merge()` keeps order and skips no-op updates, `last-project` | `src/data.rs:384-480,544-596` | CORE-CRATE | serde_json | 0 / file size / one write per change | S | MIT OR Apache-2.0 | **ADAPT** — why: show the list instantly on reopen; in scode write once per scan or on close, not on every event; never scan at IDE start. |
| 16 | `release_free_memory` | `malloc_zone_pressure_relief(null, 0)` / `malloc_trim(0)` after a scan | `src/data.rs:598-616` | IDEA | libc | 0 / −tens of MB (quoted rationale) / one call | S | MIT OR Apache-2.0 | **IDEA** — why: two `unsafe extern` blocks; copy the idea into the extension process after each scan. |
| 17 | Palette scoring | ASCII separator on the nucleo fast path ("3 times faster on 12,000 commits"), whole-word bonus 24/16 per letter, score floor 2/5 of best, one-letter-less typo pass (not over commits: "30 ms each"), commit index shape | `src/search.rs` | CORE-CRATE (pure logic) | nucleo-matcher 0.3.1 | 0 / ~29k small structs / 9–14 ms per key (quoted) | S | MIT OR Apache-2.0 | **ADAPT** — why: scode-index already has nucleo quick-open; take the typo pass and the floor, index only what the panel has opened. |
| 18 | Dashboard row model | worktrees as rows with `merged`/`fresh`, 14-day activity, ahead/behind, stash, latest tag + commits since, name from origin path, twin hints for clones | `core/src/model.rs`, `src/sidebar.rs:262-330` (no virtualisation: every row built) | UI-IDEA | none | — | M | MIT OR Apache-2.0 | **UI-IDEA** — why: the data model is right; the all-rows list must become a virtual list in scode. |
| 19 | Column-view keyboard nav | 5 panes, ←/→ pane, ↑/↓ row follows through, ⌘1/2/3 per-pane filter, Home/End/PageUp | `src/nav.rs`, `src/keys.rs`, `docs/USAGE.md` Keyboard shortcuts | UI-IDEA | none | — | M | MIT OR Apache-2.0 | **UI-IDEA** — why: matches scode's keyboard-first PRD; UI stays out of the core. |
| 20 | Diff modes | line/word/char highlight, whitespace hide, wrap, whole file, side-by-side, image 2-up/swipe/onion-skin, Markdown "Diff \| Preview", >5 MB → `BigFile` | `src/diff_menu.rs`, `src/image_diff.rs`, `src/markdown.rs`, `src/data.rs` (`BIG`, `Diff`) | UI-IDEA | `nsh-base` editor+highlight; image | — | L | MIT OR Apache-2.0 | **UI-IDEA** — why: options and thresholds are worth copying; rendering is NSH-side and stays separate. |
| 21 | Measurement shapes | `examples/scan.rs` (JOBS pool, per-project ms, 5 slowest, warm second pass); `tests/bigfile_memory.rs` (counting allocator, peak heap and time asserts) | `core/examples/scan.rs`, `core/tests/bigfile_memory.rs` | IDEA | none | — | S | MIT OR Apache-2.0 | **IDEA** — why: scode-bench already has a counting allocator; add a `scan_repos` scenario and a `bigfile_200mb` budget in that harness. |
| 22 | Self-updater | `nsh-updater` check/download/install, signed manifest | `src/update.rs`, `nsh.json` `updater` | IDEA | nsh-updater | 0 / — / 6 h timer | M | MIT OR Apache-2.0 | **SKIP** — why: an IDE extension never updates itself. |

## 3. How to keep scode lean with it

| Concern | Upstream design | scode design |
|---|---|---|
| Load trigger | scan + watcher at app start, always on, for every root | **first open** of the git panel (command or sidebar click). Nothing at IDE start: no discover, no `git`, no gix, no notify |
| Process | in-process | one `scode-git` extension process hosting `gitublo-core` minus `image`/`ureq`/`rustls`/`keyring` (deps left: gix, notify, chrono, memchr, serde, log). The UI stays in the IDE and talks over the extension bridge; `core/src/model.rs` is already serde (`Serialize, Deserialize` on every type) |
| Lifecycle | threads live for the app's life | discover + scan on open; `Watcher` created after the scan; **on close: drop `Watcher` (sends `Stop`), drop the project list and caches, exit the process** → 0 MiB, 0 % |
| Polling | none for git; 1 s `recv_timeout` loops in loader/forge; 30 s UI tick; 180 s MR refresh; 10 s pipeline; 6 h updater | none of the timers. Forge data only on explicit MR-panel open (own process). Relative times re-render only while visible |
| Caches | unbounded statics (`squash_merged_cached`, `repo_names`), `projects.json` written on every event | caches live in the extension process and die with it; write the list once per scan (or on close) into the extension's own cache dir; cap the squash cache by tips seen |
| Startup scans | full scan of 146 repos at launch (~2 s wall, all cores) | allowed only inside the open panel; budget: discover under 50 ms for a root of depth 3 (assumed), then parallel load with `JOBS = min(4, cpus)` to stay under the 10 % core budget while idle-open — the scan burst itself is user-initiated, so it is "in-use", not idle |

**Cut from upstream:** `avatar.rs`, `token.rs`/`keyring`, `http.rs` (TLS stack), `picture.rs`'s `image` half, `src/update.rs`, `nsh.json` updater, the always-on forge threads, the every-event `projects.json` rewrite, the commit index for all projects (index the open project on first ⌘K), the per-call `gix::open` (open once per scan), `chrono::Local` per timestamp (precompute the day offset once per scan).

**Budget check (brief: idle ≤ 0 MiB / 0 %; in-use ≤ 150 MiB and ≤ 10 % of one core while idle-open):**

| State | Upstream (quoted) | Our estimate (assumed) | Verdict |
|---|---|---|---|
| idle, panel closed | n/a (standalone app) | 0 MiB, 0 % (process not running) | meets |
| idle-open, no changes | 68 MB whole app with 146 repos (M1 Pro); loader/forge wake every second | extension RSS 20–30 MiB for 150 repos (`Vec<Project>` ≈ 0.2 MB/repo + gix ≈ 5–15 MiB after `malloc_trim`); CPU < 0.1 % (watcher only) | meets |
| open + scan burst | ~2 s wall on 8–10 cores | 3–5 s wall on this 6-vCPU box, 100 % of the workers during the burst (in-use, user-initiated) | meets in-use MiB; CPU burst is the scan, not idle |
| open a project | 40–240 ms | same path (`gix` log + `git status` + numstat) | meets |
| MR panel | + TLS/keyring libs | separate process, 10–20 MiB | meets |

**Prove it later:** RSS of the extension process (`/proc/<pid>/status` VmRSS / `smaps_rollup`) closed vs open on 150 repos; `perf stat -e task-clock,context-switches` on a scripted "open panel → wait for `Scanned` → 60 s idle" action (expect < 600 ms task-clock in 60 s); `GITUBLO_TIMING`-style log lines for scan ms and index KB; repeat with `JOBS=1` to get the single-core scan time. **Fallbacks:** idle-open > budget → drop the watcher, refresh on explicit command and on scode-workspace's existing debouncer events; scan > budget → discover-only list (paths + cached summaries), load `Project` details lazily per selected row; RSS > budget after scan → `release_free_memory` then a hard re-spawn of the process on panel close.

## 4. Measured numbers (quoted) vs our estimates (assumed)

| Number | Value | Source | Kind |
|---|---|---|---|
| App size | 26 MB | `README.md` Performance | quoted, single run |
| Memory, 146 repos / 8 repos | 68 MB / 41 MB | `README.md` Performance (M1 Pro 16 GB, macOS 15, release) | quoted |
| Window on screen from cache | ~0.5 s | `README.md` | quoted |
| Full scan of 146 repos | ~2 s | `README.md` | quoted (all cores) |
| Switch to another project | 40–240 ms | `README.md` | quoted |
| ⌘K over 111 projects, 12,000 commits | 9–14 ms per key | `README.md` | quoted |
| 200 MB log file | ~0.5 s, 1 MB memory; "opens in under a second" | `README.md`, `docs/USAGE.md` Big files | quoted |
| gix open + walk a few hundred commits | ~2 ms vs ≥ 30 ms for the same `git` calls | `core/src/gitx.rs:1-2` | quoted |
| Squash-merge check | up to 200 ms on big branches, then cached per tips | `core/src/project.rs:236` | quoted |
| `git check-ignore` | a few ms, asked once per folder | `core/src/watch.rs:54-56` | quoted |
| FSEvents roots | ~21 per process with the default open-file limit → parent folders above 16 roots | `core/src/watch.rs:41-43` | quoted |
| BigFile index size | 1 GB of 10-byte lines ≈ 12 MB vs 800 MB | `core/src/bigfile.rs:9-11` | quoted |
| BigFile test budgets | peak heap < 8 MiB, < 5 s for 200 MiB | `core/tests/bigfile_memory.rs:84-87` | quoted (asserts, not results) |
| Commit index | 146 projects ≈ 29,000 commits | `src/search.rs:98` | quoted |
| ASCII separator on nucleo's fast path | 3× faster on 12,000 commits; typo pass over commits 30 ms per letter | `src/search.rs:27-28, 343` | quoted |
| Release profile | `opt-level = "s"` 17% smaller than 3, no slower diff; `"z"` 38% smaller, ~15% more CPU | `Cargo.toml` `[profile.release]` comment | quoted |
| Scan leaves dirty pages | "tens of MB" returned by `malloc_trim` / `malloc_zone_pressure_relief` | `src/data.rs:598` | quoted rationale |
| Debounce / max wait | 300 ms / 2 s | `core/src/watch.rs:19-22` | quoted constant |
| MR refresh / pipeline / updater | 180 s / 10 s while running / 6 h | `src/forge.rs:21`, `src/mr_panel.rs:22`, `docs/USAGE.md` | quoted constants |
| Per-repo resident cost | ≈ 0.2 MB/repo ((68−41)/138) | derived from README | **assumed** linear |
| gix in-process footprint | 5–15 MiB RSS with one 4 MiB object cache | from `gitx.rs:31` and the 45 `gix-*` lock entries | **assumed** |
| Idle-open CPU of the watcher + 1 s loops | < 0.1 % of a core | from `recv_timeout` loops | **assumed** |
| Scan on this box (6 vCPU) | 3–5 s wall at full parallelism | scaled from the quoted 2 s on M1 Pro | **assumed** |
| Forge/keyring/TLS library RSS | 10–20 MiB | from the dep list (`aws-lc-sys`, `zbus`) | **assumed** |
| Open-project details released on close | yes | NSH component lifetime | **assumed** |

## 5. Top 5 by value per MiB

| Rank | Candidate | Value | MiB when idle / in use | Verdict |
|---|---|---|---|---|
| 1 | `load_project_with` + `discover` + read-only runner (#1, #2, #7) | the whole 146-repo dashboard in one scan; proven read-only | 0 / ~20–30 for 150 repos (assumed; 68 MB quoted for the entire app) | ADOPT + ADAPT |
| 2 | Pure parsers: status v2, `split_patch`/`join_files`, conventional commits, remote URLs (#4, #5, #6, #11) | ~700 tested lines, zero deps | 0 / ~0 | ADOPT |
| 3 | `BigFile` (#10) | 200 MB log in ~1 MB, truncation-safe | 0 / 1 per open file (quoted) | ADAPT |
| 4 | Watcher design (#9) | event-driven refresh, zero polling, worktree-aware ignore rules | 0 / 1 thread | ADAPT |
| 5 | Palette scoring + launch cache (#17, #15) | 9–14 ms per key over 29k commits; instant list on reopen | 0 / index KB + one file | ADAPT |

Counts: 22 candidates — 6 ADOPT, 9 ADAPT, 5 IDEA, 2 SKIP.

hc send t5g 'ext-gitublo: DONE 22 load_project 6/9/5/2'
