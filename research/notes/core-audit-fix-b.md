# core-audit-fix-b — post-audit fixes, Batch B (ACP, ext-host, git, app/classify, vim)

| | |
|---|---|
| Status | done — 7 / 7 items (10 findings) closed, red-first for all 5 workspaces |
| Owner | subagent `fix-b` (pi `zai/glm-5.4`, orchestrator `t1d7`) |
| Last updated | 2026-12-23 |
| Depends on | `/home/thragg/cache/scode-audit-fix-brief.md` (Batch B §), `/home/thragg/cache/audit-correctness.md`, `/home/thragg/cache/audit-security.md`, `/home/thragg/cache/audit-verify.md`; `research/notes/CORE-DECISIONS-APPLIED.md` (D10e) |
| Branch / worktree | `core/audit-fix-b` @ `/home/thragg/nsh/scode-wt-fix-b` (cut from `99d30d4`) |

Verified = read/run on this box; assumed = not measured. Environment for every command:
`TMPDIR=$HOME/cache/tmp CARGO_BUILD_JOBS=2 CARGO_PROFILE_DEV_DEBUG=0 RUSTC_WRAPPER=/usr/bin/env`,
`bash ~/cache/scode-build-guard.sh` before every cargo invocation, target dirs
`$HOME/cache/fixb-target` (root) and `$HOME/cache/fixb-<svc>-target` per service. Each
workspace was compiled once from cold (red run) and then rebuilt incrementally (fix, clippy).
Files touched only under `services/scode-acp`, `services/scode-ext-host`, `services/scode-git`,
`crates/scode-app`, `crates/scode-vim`, plus this note. No `docs/`, `specs/`, `references/`,
UI files, `THIRD_PARTY_NOTICES.md`, new dependencies, or lint relaxations. `scode-bench` was
built and tested (`60 / 0 / 0`) because `classify` changed; none of its assertions needed to
follow. aarch64 syscall numbers: not applicable to Batch B (Batch A item H-2).

## Findings

| id | file:line (after) | fix | test | red → green |
|---|---|---|---|---|
| B1 CORR HIGH-1 | `services/scode-ext-host/src/service.rs:529` | `activate` checks `self.cancelled(generation)` after `drive`, as `call` does: `cancelled_at` (runner dropped, extension inactive, not quarantined) and `E_CANCELLED "cancelled"` instead of `E_TIMEOUT "extension fault: epoch"` + sticky quarantine | `host_suite.rs:747 cancel_mid_activate_answers_e_cancelled_and_is_not_sticky` (new fixture `tests/fixtures/activate_loop.wat`: an `activate` that loops) | red: `left: Timeout right: Cancelled` on `WireError { code: Timeout, message: "extension fault: epoch" }` |
| B2 SEC M-5 | `services/scode-ext-host/src/service.rs:434-442` | omitted `grants` → `[]` (`authorize` refuses a package that requests anything: `E_PERMISSION "a requested capability is not granted"`); `scope` required (`E_PARSE "install needs a scope"`); `source` required (`E_PARSE "install needs a source"`), never forged as `Source::User`. Doc row in the module header updated | `host_suite.rs:679 install_omissions_fail_closed`; tests that relied on omission now pass `grants`/`scope`/`source` explicitly (`common::install` = `[]`, `"global"`, `"policy"`; new `common::install_with`) | red: `unexpected ok Object {"grants": ["editor.read"], …, "receipt": "…\"source\":\"user\"}\n"}` |
| B3 CORR HIGH-2 | `services/scode-acp/src/catalog.rs:157` | the probe's wall deadline is `E_TIMEOUT "catalog deadline"` (was `E_CANCELLED`); D10e site missed by `18a795c`. `cancelled()` stays for `agent exited` (not a deadline) | `tests/turn_direct.rs:125 catalog_probe_deadline_is_e_timeout` (direct `probe` of a silent `sleep 30`, 300 ms deadline) | red: `left: Cancelled right: Timeout` |
| B4 SEC M-4 | `services/scode-acp/src/service.rs:506-512` | `catalog` requires `trusted: true` (JSON bool) exactly like `open`, else `E_PERMISSION "workspace not trusted"` before any spawn; module doc row updated | `tests/service_suite.rs:174 catalog_refuses_an_untrusted_workspace_before_spawning` (omitted / `false` / `"true"`; asserts no pidfile, no `mock.log`, `agentsAlive == 0`, then a trusted probe succeeds) | red: `unexpected ok Object {"name": "acp-mock-agent", …}` (the agent ran for an untrusted root) |
| B5 CORR MED | `services/scode-git/src/git.rs:235-312` | `run` delegates to `run_command(command, label, deadline)`: one `deadline_at` shared by `pump` and a new `wait_bounded` (`try_wait` every 5 ms until `deadline_at`); `Ok(None)` → `kill` + `wait` + `E_TIMEOUT "<label>: deadline"` with detail `deadline:<ms> ms`. Spawn errors keep `git <args>` + `spawn git: …`; doc comment now says `E_TIMEOUT` | `git.rs:395 child_alive_after_pipe_eof_is_killed_at_the_deadline` (sh that closes both pipes then `exec sleep 30`; asserts `Timeout`, message, detail, `< 5 s`, pid gone); `git.rs:439 child_exiting_after_pipe_eof_is_reaped_with_its_status` (exit 3 after EOF is `E_IO`, not a false deadline) | red (old `run` + unbounded `wait`, tests appended): `called Result::unwrap_err() on an Ok value: []` after `finished in 30.00s` |
| B6 CORR MED | `crates/scode-vim/src/buf.rs:311` | mark remap iterates the emitted `changes` (accepted edits only, shifted coordinates), `removed = end.saturating_sub(start)`; dropped edits (inverted, out of range, off boundary, no-op) no longer reach the mark math, so `usize` underflow is impossible | unit tests `buf.rs:455 dropped_edits_never_move_marks_or_underflow`, `:467 valid_edits_move_marks_once`, `:478 later_edits_compare_against_the_shifted_marks` | red: `panicked at crates/scode-vim/src/buf.rs:315:33: attempt to subtract with overflow`; `left: [('a', 3), ('b', 5)] right: [('a', 2), ('b', 4)]` |
| B7a CORR MED | `crates/scode-app/src/project.rs:126-130` | `classify_path` errors propagate (fail closed) except `NotFound` (a not-yet-written buffer), independent of `allow_binary` | `tests/w90_classify.rs:491 w90_open_document_fails_closed_on_router_errors` (directory with and without `allow_binary`: `E_UNSUPPORTED "not a regular file"`, the router's refusal) | red: `left: Io right: Unsupported` on `read …/sub: Is a directory` |
| B7b CORR MED | `crates/scode-app/src/project.rs:1127` | session restore opens tabs with `OpenOpts::default()` so the router classifies first; a tab that became binary/PDF/image/archive is not restored | `tests/w32_gaps.rs:723 w32_g8_binary_session_restore_reopens_with_allow` (assertion updated per the brief: binary tab dropped, text tab restored) | red: `left: 2 right: 1` (`data.bin` restored as a binary tab) |
| B7c CORR MED | `crates/scode-app/src/classify.rs:231` | `open(O_RDONLY \| O_NOFOLLOW \| O_CLOEXEC \| O_NONBLOCK)`: a no-op on regular files, returns at once on a named pipe with no writer; `fstat` then refuses it as not a regular file. Module + fn docs updated | `tests/w90_classify.rs:446 w90_classify_path_refuses_a_fifo_without_blocking` (FIFO via `rustix::fs::mknodat`, probe on a thread with a 5 s bound so a block is a failed assertion, not a hung binary; also `open_document_with { allow_binary: true }` on the FIFO) | red: `classify_path on a FIFO with no writer did not answer within 5s (blocked)` |
| coupling A | `services/scode-acp/tests/common/mod.rs:97` (`sandbox = false`, new), `services/scode-git/tests/common/mod.rs:142` (`false`, already), `services/scode-ext-host/tests/common/mod.rs:137` (`true`, already) | helpers set `Launch::sandbox` explicitly, so the Batch A default flip to `sandbox: true` cannot change how these panel services are spawned in tests | existing suites | n/a (by construction) |
| coupling A | ext-host / acp / git tests | no test depends on `bump_gen` being silent on the wire (raw-channel tests use explicit gen + `Op::Cancel`); verified by reading | — | — |

Also closed as a side effect of B6 (audit LOW, correctness §5): marks are compared against later edits'
shifted coordinates (`later_edits_compare_against_the_shifted_marks`: `0123456789`, delete `[2,5)` then
`[5,7)`, mark 6 → 2, mark 9 → 4; the old loop answered 3 and 5).

## Commands and counts

Red runs (tests written first, fix absent):

```
CARGO_TARGET_DIR=$HOME/cache/fixb-target cargo test -p scode-vim --lib buf::tests           → 1 passed; 2 failed   (~/cache/fixb-vim-red.log)
cd services/scode-git  && CARGO_TARGET_DIR=$HOME/cache/fixb-scode-git-target cargo test --lib git::tests → 2 passed; 1 failed in 30.00 s (~/cache/fixb-git-red.log)
cd services/scode-acp && … cargo test --test service_suite --test turn_direct catalog        → 1/1 and 0/1 failed  (~/cache/fixb-acp-red.log)
cd services/scode-ext-host && … cargo test --test host_suite -- install_omissions cancel_mid_activate → 0 passed; 2 failed (~/cache/fixb-exthost-red.log)
CARGO_TARGET_DIR=$HOME/cache/fixb-target cargo test -p scode-app --test w90_classify --test w32_gaps -- <3 tests> → 0/2 and 1 passed; 1 failed (~/cache/fixb-app-red.log)
```

Green runs (fix in place), then `cargo fmt --check` and `cargo clippy --all-targets -- -D warnings` per
workspace (all exit 0; root clippy restricted to `-p scode-app -p scode-bench -p scode-vim`; the only
warnings are the three pre-existing unused-workspace-dependency manifest warnings):

| workspace | command | passed / failed / ignored | before |
|---|---|---|---|
| root (`scode-app` + `scode-bench` + `scode-vim`) | `cargo test -p scode-app -p scode-bench -p scode-vim` | **607 / 0 / 6** = app 380 / 0 / 5, bench 60 / 0 / 0, vim 167 / 0 / 2 (`~/cache/fixb-root-full.log`) | app +2, vim +3 |
| `services/scode-git` | `cargo test` | **58 / 0 / 1** (`~/cache/fixb-git-full.log`) | 56 / 0 / 1 (+2) |
| `services/scode-acp` | `cargo test` | **73 / 0 / 1** (`~/cache/fixb-acp-full.log`) | 71 / 0 / 1 (+2) |
| `services/scode-ext-host` | `cargo test` | **28 / 0 / 1** (`~/cache/fixb-exthost-full.log`) | 26 / 0 / 1 (+2) |

`vim_properties` on fresh seeds (the test binary built from the fixed tree, run 25× as its own process,
`--test-threads=2`): **25 / 25** green, `3 passed` each (`~/cache/fixb-vim-props-{1..25}.log`);
`tests/vim_properties.proptest-regressions` is unchanged (`git status` clean for it).

## Residuals

- `catalog` still defaults `root` to the open session's root, or `/` with no session, once `trusted` is
  `true`; the trust flag is the host's assertion, not a check (same model as `open`). Not changed: the
  brief asks for the gate.
- Session restore drops a non-text tab silently (no `notice`); a user who explicitly opened a binary with
  `allow_binary` loses that tab on restart. Matches the brief's "restore only `TextSource`".
- `git.rs`: `child.kill()` targets the direct child only (as before); a grandchild that inherited no pipe
  is not signalled. The service runs in the supervisor's process group, which `close()` kills as a whole.
- Mark remap still moves marks before `VimDoc::edit` and has no rollback when the sink rejects the batch
  (audit LOW, unchanged; only reachable through a command bug).
- `cargo fmt` reformatted nothing outside the touched files; `git diff --stat`: 14 files, +665 / −64.
