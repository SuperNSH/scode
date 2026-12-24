# scode — handoff state (2026-12-24, orchestrator `t1fs`)

| | |
|---|---|
| Status | **paused** at the owner's request, mid final gate of the audit v3 follow-up pass. 2 branches ready to merge, 1 known bug open on `master`, 1 Draft PR. Nothing is running on `usr1`. |
| Owner | orchestrator (pi `zai/glm-5.4`, terminal `t1fs`, parent `hmz-m3-max/t39b`); repo owner hmziq |
| Last updated | 2026-12-24 |
| Depends on | `research/notes/ROOT-CORE-SUMMARY.md` §14–§16, `research/notes/CORE-PROGRESS.md`, `research/notes/audit-v3-fix-*.md` (worker notes), `/home/thragg/cache/audit-opus.md` (findings), `/home/thragg/cache/audit-fix-orch-prompt.md` + `audit-fix-followup-prompt.md` (directives) |

Self-contained: a reader with no memory of the pass can resume from §5. Paths are on `usr1` unless they start with `https://`.

## 1. Where everything lives

| What | Where | State |
|---|---|---|
| Repository | `/home/thragg/nsh/scode` (local `master`) | **`534b1f7`**, clean; 11 `--no-ff` merges + 2 orchestrator commits on top of `daaa30d` (100 commits) |
| Upstream | `origin` = `git@github.com:SuperNSH/scode.git` | `master` = `f1bd1d0` ("Merge pull request #1 from hmziqagent/feat/root-core"); **not writable from this box** (SSH key of `hmziqagent` is not authorised) |
| Fork | `fork` = `https://github.com/hmziqagent/scode.git` (gh account `hmziqagent`) | `audit-v3-fixes` = `534b1f7` (= local `master`); `fix/img-rem` = `2b5bb45`; `fix/docs-tla-sync` = `aaf1f8b` |
| Draft PR | https://github.com/SuperNSH/scode/pull/2 | base `SuperNSH:master`, head `hmziqagent:audit-v3-fixes`, 227 commits ahead; body = summary + pause state. Mark **ready** only after §5 is done |
| Worktrees | `/home/thragg/nsh/scode` (`master`) · `/home/thragg/nsh/scode-wt-fix-img-rem` (`fix/img-rem` @ `2b5bb45`, clean) · `/home/thragg/nsh/scode-wt-fix-docs-tla-sync` (`fix/docs-tla-sync` @ `aaf1f8b`, clean) | keep the two until merged |
| Terminals | `t1fs` (this orchestrator). All subagents (`fix-*`) and all gate terminals have exited/been removed | nothing live |
| Caches | `~/cache/verify-target` (43 GiB, kache-free build of everything — reuse for gates) · `~/cache/fix-img-rem-target` (1.1 GiB, `fix/img-rem`'s warm build) · `~/cache/tmp` (TMPDIR; also the red/green logs `img-red*.log`, `img-rem-*.log`, `fes-red-*.log`) · `~/cache/audit-v3-*.md` (briefs, PR body) | disk 63 % used (180 GiB free) |
| Specs | `specs/tla/` — 8 specs, `run.sh` runs TLC on every `*.cfg`; `tla2tools.jar` is gitignored but present (2.2 MB); java 21 | 8/8 green on `master`'s specs and on `fix/docs-tla-sync`'s updated specs |

Machine: `usr1`, 6 vCPU, 11 GiB RAM, **no swap**. Toolchain: rustc/cargo 1.100.1, edition 2024, `rust-version = 1.97`. `~/.cargo/config.toml` sets
`build.target-dir = ~/.cache/cargo-target` (56 GiB; never use — set `CARGO_TARGET_DIR` explicitly) and `rustc-wrapper = kache` (a compile-cache
daemon; fine for subagents, **disable it for gates**: `RUSTC_WRAPPER=/usr/bin/env`, see §16.1 of the summary).

## 2. Project state in one page

scode = a desktop IDE core on Native Shell (NSH). **UI (TSX, `src/`, `App.tsx`, `nsh.json`, `ext/scode-native/`) is not in this pass's scope** — the
pure-Rust core is. Approved per `docs/START-HERE.md` (`Approved: yes`).

| Layer | Members | Role |
|---|---|---|
| Root Cargo workspace (`/home/thragg/nsh/scode/Cargo.toml`, 13 crates) | `scode-proto` (errors/protocol types) · `scode-doc` (shadow of the editor buffer, coords, diff) · `scode-syntax` + `scode-languages` (tree-sitter) · `scode-workspace` (fs, save/verify, encoding, watch, backups, settings) · `scode-index` (file index) · `scode-lsp` (in-house LSP client) · `scode-search` (text/structural/AST) · `scode-app` (the app core: project, documents, poll, features, search, intel) · `scode-service` (`scode-ipc/v1`: frame/wire/channel, child loops `run`/`run_concurrent`, Supervisor, Linux sandbox Landlock+seccomp, `systemd-run --user --scope` memory limit) · `scode-vim` (opt-in Vim keymap core, default off) · `scode-ext` (extension capability algebra, receipts, scope matcher, wasmtime host behind `wasm`) · `scode-bench` (divan benches) | pure cores, no UI, `#![forbid(unsafe_code)]` + `#![deny(missing_docs)]` everywhere (exceptions: vendored `memtag`, `reader-core`) |
| Services (6 separate Cargo workspaces under `services/`) | `scode-git` (unsandboxed by design: execs `git`; **trust hard gate**) · `scode-acp` (Agent Client Protocol lane; unsandboxed, execs agent CLIs) · `scode-pdf` (vendored darkline/hayro reader-core + reader-export + memtag) · `scode-img` (>24 MP tiled renderer, memtag) · `scode-archive` (ZIP) · `scode-ext-host` (lazy WASM host, FD-only sandbox) | each spawned by `scode-service::Supervisor` over a socketpair; `scode-ipc/v1` frames |
| Specs | `specs/tla/*.tla`: DocSync, SaveWatch, LspSync, ExtRpc, SearchCancel, ServiceLifecycle, AcpApproval, AcpCatalog | TLC model checks; `MUTATION.md` |
| Docs | `docs/` (PRD chapters, ADRs, `ARCHITECTURE-EXTENSIONS.md`), `research/notes/` (the running log — **this is where state lives**), `tasks/M1.md` | docs/ was synced to the code on `fix/docs-tla-sync` (not merged yet) |

**Last fully green gate** = `master` `f9af1d0` (§16.1 of the summary): root **1 494 / 0 / 12** + `scode-ext --features wasm` **54 / 0 / 0**;
`vim_properties` green; services archive 41/0/1 · img 35/0/1 · pdf 141/0/1 · git 72/0/1 · acp 103/0/1 · ext-host 36/0/1; clippy `-D warnings` 0 and
fmt clean in every workspace; TLC 8/8. **Unique 1 935 passed / 0 failed / 18 ignored.**

**Since then on `master`** (follow-up pass): `d3b17c4` (F3 ext scope) and `534b1f7` (F2 svc M10/M16/M17) were merged on their own gates (ext
51/0/0 + wasm 66/0/0, ext-host 44/0/1; service 122/0/1, acp 107/0/1) — **but the first combined gate on `534b1f7` has 3 open failures** (§5.1).

Gate forms (use exactly these; they are the `core-*.md` recorded forms):
- root: `cargo fmt --all -- --check` · `cargo clippy --workspace --all-targets -- -D warnings` · `cargo clippy -p scode-ext --features wasm --all-targets -- -D warnings` · `cargo test --workspace --no-fail-fast` · `cargo test -p scode-ext --features wasm` · `cargo test -p scode-vim --test vim_properties`
- git, acp, archive, ext-host: `cargo fmt --all -- --check` · `cargo clippy --all-targets -- -D warnings` · `cargo test --no-fail-fast` (from inside the service dir)
- img: **`cargo fmt -p scode-img -- --check`** (never bare `cargo fmt`: `vendor/memtag.rs` must stay verbatim) · `cargo clippy -p scode-img --all-targets -- -D warnings` · `cargo test -p scode-img --no-fail-fast` — **run alone**, its 5 s idle-switch test is load-sensitive
- pdf: **first-party only**: `rustfmt --edition 2024 --check src/lib.rs src/main.rs tests/*.rs tests/common/mod.rs benches/pdf_bench.rs` · `cargo clippy --workspace --no-deps --exclude reader-core --exclude reader-export --all-targets -- -D warnings` · `cargo test --workspace --no-fail-fast` (vendored `reader-core`/`reader-export` are not fmt-clean at `master`, one pre-existing upstream clippy warning in `hayro/raster.rs`)
- specs: `cd specs/tla && ./run.sh` (`export JAVA_TOOL_OPTIONS=-Xmx1g`; exit 0 = 8/8)

## 3. DONE

### 3.1 Audit v3 fix pass (`daaa30d` → `f9af1d0`; findings = `/home/thragg/cache/audit-opus.md`)

| Finding(s) | Merge | What landed (evidence: the worker note) |
|---|---|---|
| **C1** git RCE | `987df59` | no `git` before `trusted` (spy `git` on PATH: zero runs); `-c log.showSignature=false`; every configured `filter.*` command blanked; bare repos kept — `audit-v3-fix-git.md` |
| **H1+M5, H2, M1–M4, M6, M7, M48**, 9 app/ws LOWs | `bc88794` | disk hash on every save, never-existed docs, `E_ENCODING` on unmappable chars + `save_document_as_utf8`, `O_NONBLOCK`+`fstat` reads, one open gate, `%PDF-` must lead, check-before-swap reload, gated auto-reload, rolling backups, finished trash copies kept, non-recursive settings watches (no 500 Hz lock loop) — `audit-v3-fix-app-save.md` |
| **H16, H17, M49, M50, M33, M34**, doc/index LOWs | `657824f` | server `PositionEncoding` on unmirrored edit plans; stale structural rewrites `E_CONFLICT`, shared drain, closed-file backups, disk I/O outside the app lock; `OversizedFrame` restarts; `allowed_roots` read-only; history cleared on resync; linear ascending batch path 52.8 s → 0.36 s — `audit-v3-fix-lsp-search.md` |
| **H3, M8–M15**, 4 svc LOWs | `b33cab9` + `e1f086b` | payload JSON both ways, `E_UNSUPPORTED "reply too large"` fallback, capped error replies, no `fault` on encode; `started` notice + deadline-from-job-start; EINTR retried; spawn-failure deadlock gone; `CMSG_CLOEXEC`; sandbox denies `setpgid`/signals/metadata/`truncate` + Landlock scopes; non-blocking `bump_gen`; `systemd-run --user --scope` memory limit; explicit quarantine identity. Orchestrator fix `e1f086b`: raw payload of `pixels: None` replies was dropped (archive `extract`) — `audit-v3-fix-service.md` |
| **H15, M35–M43, M45–M47**, Vim LOWs | `6a81094` | `:g` tracks marked lines; regex step/depth limits (`E363`); counts clamped; `:normal @:` guard; counted macros stop on failure; non-ASCII ignore-case; `gg=G` nests; `:w !cmd`/`:w\|q`; byte-exact tag objects; linear word motions; `U` after `dd`; block `A` pads — `audit-v3-fix-vim.md` |
| **H4+M18, H6, H7, H8, H3 acp, M17 (½), M19, M20**, acp LOWs | `9bb2283` | four permission bypasses closed + `rawInput`/`execute` never auto-allowed; `session/load` without `sessionId`; **ACP protocol change**: `prompt` returns at once, `events` carries status/request/error, `cancel` = `bump_gen`; updates/queued requests/`-32601` while a permission request is open; kill-first bounded `close` — `audit-v3-fix-acp.md` |
| **H12, H13** (reproduced with crafted PDFs), **H14, H3 pdf, M26–M30, Imp #5**, 4 pdf LOWs | `8befc9e` | glyph/run/page/path caps, 256 MiB decoded cap, 1 GiB allocator hard cap, neighbour-only joins; `resolve_matches` caret ranges + rects; encrypted → `E_PERMISSION` + `passwordRejected`; exact sizes to 20 000 pages; cancel honoured; caches freed at the cap — `audit-v3-fix-pdf.md` |
| **M31, M32, Imp #4**, 3 ext LOWs | `8a3838c` | store-wide wasm memory cap, 64 memories/instance, instantiation under the activation budget; cancelled broadcast keeps unvisited extensions; 1 MiB document in one frame; receipts bound to the package digest; re-install validates first; idle exit waits `REPLY_GRACE` — `audit-v3-fix-ext.md` |
| **H10, H3 archive, M21–M23, Imp #6**, 2 archive LOWs; **H11**, H3 img | `f9af1d0` | flat sorted index bounded while building; inflate position kept; zeros-leading files read; skip/take pages; img tile plan capped at 16 384 + viewport, dimensions > 2^31-1 refused — `audit-v3-fix-img-archive.md` |
| Summary | `8b0d94f`, `2dca108` | `ROOT-CORE-SUMMARY.md` §16, `CORE-PROGRESS.md`, `THIRD_PARTY_NOTICES.md` (45 rows) |

Disproved with evidence: M44 (vim), the doc coords batch LOW, the svc hide-timer race. Not reproducible on the merged base: H3 ext side, H3 acp fatality.

### 3.2 Follow-up pass (`2dca108` → `534b1f7` + 2 branches; directive = `/home/thragg/cache/audit-fix-followup-prompt.md`)

| WS | Branch / merge | Done | Gate |
|---|---|---|---|
| **F3 ext-scope** | merged `d3b17c4` | consent `scope` enforced: pure linear matcher (`global` · `workspace:<id>` via `workspaceId` on install/call/event/document · `roots:<glob>` at `editor.read`, push never refused); invalid scopes refused at install; guest `err` capped at 16 KiB; `skippedReasons` — `audit-v3-fix-ext-scope.md` | ext 51/0/0 · wasm 66/0/0 · ext-host 44/0/1 |
| **F2 svc-m10-m16-m17** | merged `534b1f7` | **M10 Option 1**: CLOEXEC invariant pinned by `tests/fd_inheritance.rs`, `core-audit-v3-BLOCKER.md` → resolved. **M16**: optional `scope` on requests, `ServiceHandle::cancel_scope` (`cancel {gen, scope}`, no generation bump), `Supervisor::request_scoped`, per-request `CancelToken` registry in `run_concurrent`; unscoped cancel unchanged. **M17 second half**: `{"notice":"pgid"}` / `{"notice":"pgid_clear"}` notices, Supervisor SIGKILLs descendant-led groups on close/fault/deadline/Drop, `Channel::recv_reply` skips every notice, scode-acp wired (`tests/pgid_notice.rs` both sides, 0 survivors). `AtomicU8` import gated — `audit-v3-fix-svc-m10-m16-m17.md` | service 122/0/1 · acp 107/0/1 — **but see §5.1** |
| **F1 img-rem** | `fix/img-rem` @ `2b5bb45`, **not merged** | M24 (16-bit PNG 8 B/px, row-streamed, peak 12 → ≤ 8 B/px, cap is a parameter), M25 (JPEG trailing data via forward marker scan), LOWs a–e red→green, LOW f proven already `E_PARSE`; `vendor/memtag.rs` untouched, no deps — `audit-v3-fix-img-rem.md` | own gate **57 / 0 / 1**, fmt `-p scode-img` + clippy clean |
| **F4 docs-tla-sync** | `fix/docs-tla-sync` @ `aaf1f8b` (`db9b9fb`, `f2139d7`, `aaf1f8b`), **not merged** | `docs/ARCHITECTURE-EXTENSIONS.md` §2/§5/§5.2/§5.3/§6.3 synced (incl. F2 `scope`/`pgid`, F3 scope grammar); `ServiceLifecycle.tla` (+5 inv), `AcpApproval.tla` (+3 inv); `core-ext-host.md`, `core-acp.md`; `OWNER-DECISIONS.md` §E row 72 — `audit-v3-fix-docs-tla-sync.md` | **TLC 8/8** (ServiceLifecycle 1 734 249 / 205 240, AcpApproval 12 604 / 4 040), 21/21 mutations killed |

Protocol changes a host/UI author must know (all documented in the worker notes' "Protocol" sections): ACP non-blocking `prompt`/streaming `events`/`bump_gen`
cancel; `scode-ipc/v1` `payload_json`, `started` notice, deadline from start, `E_UNSUPPORTED "reply too large"`, capped error replies, `pgid`/`pgid_clear`
notices, optional request `scope` + `cancel {gen, scope}`; git `open { root, trusted }` hard gate and `diff_text` → `result.patch`; pdf `find` reply
(`rects`, caret `range`, `previewCut`), `encrypted`/`passwordRejected`/`wasEncrypted`/`exactSizes`, `truncated`; archive flat index + `truncated`; img
`tiles.truncated`, `MAX_TILES = 16 384`, `MAX_DIMENSION`; extension `scope` grammar + `workspaceId` + `skippedReasons`; receipts carry `digest`.

## 4. Deferred / owner items that remain by design

- NSH 0.11.0 **UI wiring wave** (not started, out of scope for the core pass): `scode-app` must follow ACP turns via `events` and cancel with `bump_gen` /
  `cancel_scope`; git panel must show the trust prompt and re-send `open { trusted: true }`; hosts spawning pdf/img must pass
  `SandboxPolicy::with_font_dirs(default_font_dirs())` (default policy is now empty); `VimAction::Save` is a struct variant; `workspaceId` on
  install/call/event/document for `workspace:`-scoped extensions; hosts must understand `pgid` notices (the reference `Supervisor` does).
- **Gate #9**: the NSH fork rebase conflict in `crates/nsh-base/tests/base/editor.rs` (owner; see `ROOT-CORE-SUMMARY.md` §15.5).
- Licence allowlist / `deny.toml` (F-6), per-kind cancel UI, events not scoped by `roots:` (a redaction decision), `BlockHashIndex` + probe retirement,
  `delta_history_cap` setting, `verify_disk` mtime+len fast path — all listed in the worker notes' Follow-ups and `CORE-DECISIONS-APPLIED.md`.

## 5. LEFT — exact

### 5.1 Open bug on `master` `534b1f7` (found by the first combined gate; root cause known, **not fixed**)
`crates/scode-service/src/child.rs` (F2's M16): `run_concurrent` registers a per-request `CancelToken` in the hook registry, while the dispatch's own
`CancelHook::track` registration (`child.rs:181`) for the same request id still exists. An unscoped `cancel { gen }` fires **both** entries and the reply
reports the number of fired registrations — `child.rs:552` `Ok(Answer::from(json!({ "cancelled": fired })))` with `fired` from `fire_where`
(`child.rs:231`, `cancel_through` `:218`, `cancel_scope` `:227`) — so one in-flight request answers `cancelled: 2`.
Failing tests (deterministic, reproducible alone): `services/scode-git/tests/watch.rs:245` `cancel_interrupts_a_pending_watch` (asserts at `:263`,
`cancelled == 1`); `services/scode-ext-host/tests/host_suite.rs:597` `cancel_mid_call_answers_e_cancelled` (`:647`) and `:747`
`cancel_mid_activate_answers_e_cancelled_and_is_not_sticky` (`:787`). Before F2 they were green (git 72/0/1, ext-host 44/0/1 on F3).
**Fix (either, then keep both suites + service's `tests/scoped_cancel.rs`, `child_concurrent.rs`, `pgid_notice.rs`, `fault_suite.rs` green):**
(a) count distinct cancelled request ids in `fire_where`'s result (a request tracked twice counts once), or (b) make `track` replace the per-request
registration of the same id (one entry per request; the dispatch's canceller wins). Prefer (b) if the registry key is the request id — it also
removes the double fire. Red first: the three tests above are the red. Re-gate: `cargo test -p scode-service`, then git and ext-host suites.

Third failure: `crates/scode-app` `project::w87_tests::w87_an_lsp_restart_opens_the_projects_documents_in_the_fresh_server_and_never_the_detached_document`
— **passes alone (0.69 s)**; it failed once while another agent's `cargo test --workspace` was running. Load-flaky, not a regression: re-run alone, or gate
with nothing else building.

### 5.2 Merges pending
1. `fix/img-rem` (`2b5bb45`) — `--no-ff` onto `master`; gate it **alone** (img lifecycle idle test is load-sensitive; use `~/cache/fix-img-rem-target`).
2. `fix/docs-tla-sync` (`aaf1f8b`) — `--no-ff`; its only gate is TLC 8/8 (re-run on `master` after the merge).

### 5.3 Final gate + bookkeeping (after 5.1–5.2)
Full gate per §2 forms on the final `master` (root + wasm + `vim_properties` + 6 services + clippy + fmt) **and** `specs/tla/run.sh` 8/8; then
`ROOT-CORE-SUMMARY.md` §16.5 (replace this paused state with the closing numbers) and `CORE-PROGRESS.md` ("0 deferred audit items remain"); mark PR #2
ready; report to `hmz-m3-max/t39b`.

## 6. Resume runbook (exact, on `usr1`)

Every shell command starts with:
`export PATH="/home/thragg/.bun/bin:/home/thragg/.cargo/bin:/home/thragg/.local/bin:$PATH"; export TMPDIR="$HOME/cache/tmp"; export CARGO_PROFILE_DEV_DEBUG=0; export CARGO_TARGET_DIR="$HOME/cache/verify-target"; export CARGO_BUILD_JOBS=3; export RUSTC_WRAPPER=/usr/bin/env`
Build slots: `flock -o "$HOME/cache/tmp/cargo-slot-{0,1}.lock"` (max 2 concurrent cargo runs on the box; `-o` so fixtures cannot inherit the lock fd).
Never `/tmp`. Never `git stash` (shared across worktrees). Never `pkill` a pattern that matches your own command line.

1. **Fix 5.1** in `/home/thragg/nsh/scode` on a branch `fix/cancel-double-count` cut from `master`: edit `crates/scode-service/src/child.rs`; red = the three tests; green = `cargo test -p scode-service --no-fail-fast` (122/0/1 or more) + `cd services/scode-git && cargo test --no-fail-fast` (72/0/1) + `cd ../scode-ext-host && cargo test --no-fail-fast` (44/0/1); `cargo fmt --all -- --check`, `cargo clippy --workspace --all-targets -- -D warnings`; commit; `git merge --no-ff` onto `master`; `hc run --bg` + `hc wait` for anything over ~2 min.
2. **Re-run the flaky app test alone**: `cargo test -p scode-app --lib w87_an_lsp_restart` → must pass.
3. **Merge `fix/img-rem`**: with nothing else building: `cd /home/thragg/nsh/scode-wt-fix-img-rem/services/scode-img && CARGO_TARGET_DIR=$HOME/cache/fix-img-rem-target CARGO_BUILD_JOBS=2 cargo fmt -p scode-img -- --check && cargo clippy -p scode-img --all-targets -- -D warnings && cargo test -p scode-img --no-fail-fast` → 57/0/1; verify `git diff --quiet 2dca108 fix/img-rem -- services/scode-img/vendor/memtag.rs`; then `git -C /home/thragg/nsh/scode merge --no-ff fix/img-rem`; `git worktree remove /home/thragg/nsh/scode-wt-fix-img-rem`; `git branch -d fix/img-rem`; `rm -rf ~/cache/fix-img-rem-target`.
4. **Merge `fix/docs-tla-sync`**: `git merge --no-ff fix/docs-tla-sync`; `cd specs/tla && JAVA_TOOL_OPTIONS=-Xmx1g ./run.sh` → exit 0 (8/8); `git worktree remove /home/thragg/nsh/scode-wt-fix-docs-tla-sync`; `git branch -d fix/docs-tla-sync`.
5. **Full gate** (§2 forms, one workspace at a time, kache-free, in `hc run --bg` terminals): root → wasm → `vim_properties` → git, acp, ext-host, archive → img (**alone**) → pdf → TLC. Expected: root ≥ 1 494/0/12 + wasm ≥ 66/0/0; git 72/0/1; acp 107/0/1; ext-host 44/0/1; archive 41/0/1; img 57/0/1; pdf 141/0/1; TLC 8/8; clippy 0; fmt clean.
6. **Bookkeeping**: `ROOT-CORE-SUMMARY.md` §16.5 closing numbers; `CORE-PROGRESS.md` status row "0 deferred audit items remain"; commit `docs(notes): audit v3 follow-up closing gate`.
7. **Publish**: `git push fork master:audit-v3-fixes` (fast-forward; updates PR #2), then `gh pr ready 2 --repo SuperNSH/scode` (or leave Draft for the owner); **never** push to `origin/master`.
8. **Report**: `hc send hmz-m3-max/t39b "audit-fix-orch: FOLLOWUP DONE <sha> <counts> TLC 8/8"`; remove gate terminals (`hc kill`/`hc rm`); keep `~/cache/verify-target`.

## 7. Rules that keep this box safe (learned in this pass)

- 6 vCPU / 11 GiB / no swap: ≤ 2 concurrent cargo runs (`flock -o` slots), `CARGO_BUILD_JOBS=2` for subagents (3 for the orchestrator gate), `free -g` available ≥ 3 before each build, per-agent `CARGO_TARGET_DIR` under `~/cache/`, delete it after merge.
- Subagents: interactive `pi` via `hc run --bg --cwd <worktree>` with a scoped brief (owned files, red-first, report via `hc send t1fs`), `--thinking medium` for protocol/sandbox/TLA work; never `-p`; never nested subagents; `git stash` forbidden; fixtures killed on every path.
- Process-wide counters (`/proc/self/statm` RSS, `rchar`) are not per-test measurements: use structural sizes or single-process probes.
- After every `scode-ipc/v1` change, re-grep `services/*/tests` for raw-frame readers (`read_exact(&mut prefix)`, `Reply::from_header`) — `Channel::recv_reply()` skips all notices; `scode-img/tests/lifecycle.rs` skips `started` by hand.
- Merge only after the branch's own gate **and** re-run the combined gate: F2 and F3 were green alone and red together (§5.1).

## 8. File index

Worker notes: `research/notes/audit-v3-fix-{app-save,lsp-search,vim,service,git,acp,pdf,ext,img-archive}.md` (pass 1), `audit-v3-fix-{svc-m10-m16-m17,ext-scope,img-rem,docs-tla-sync}.md` (follow-up), `core-audit-v3-BLOCKER.md` (resolved). Summaries: `ROOT-CORE-SUMMARY.md` §15 (previous pass), §16 (+§16.5 paused state), `CORE-PROGRESS.md`, `CORE-DECISIONS-APPLIED.md`, `OWNER-DECISIONS.md` (§E row 72 = docs/spec sync authorisation, on `fix/docs-tla-sync`). Directives and briefs: `~/cache/audit-opus.md`, `audit-fix-orch-prompt.md`, `audit-fix-followup-prompt.md`, `audit-v3-brief-*.md`, `audit-v3-fu-*.md`, `audit-v3-pr-body.md`. Gate logs: `~/cache/audit-v3-gate-*.log`, `audit-v3-verify-*.log`.
