# Core & services implementation — progress

| | |
|---|---|
| Status | **complete** — 8 workstreams + decision follow-up + post-audit fix pass merged and verified at `cc52d66`; **audit v3 fix pass merged at `f9af1d0`** (root 1494/0/12 + wasm 54/0; vim_properties green; services 428/0/6; TLC 8/8; **1 935 unique passed, 0 failed, 18 ignored**); open: img M24/M25/LOWs (new workstream), owner follow-ups in `ROOT-CORE-SUMMARY.md` §16.4; decisions in `CORE-DECISIONS-APPLIED.md`, follow-ups F-1…F-12 tracked there |
| Owner | orchestrator (pi `zai/glm-5.4`, terminal `t1d7`; audit v3 pass `t1fs`) |
| Last updated | 2026-12-24 |
| Depends on | `/home/thragg/cache/scode-orch-prompt.md`, `docs/ARCHITECTURE-EXTENSIONS.md`, `research/notes/ROOT-CORE-SUMMARY.md` |

Scope: pure-Rust core crates (`crates/`), separate-workspace services (`services/`), TLA+ specs
(`specs/tla/`), probes (`research/probes/`). **No UI** (no `nsh.json`, `src/`, `App.tsx`,
`ext/scode-native`). Baseline at start: `master` @ `2b0f20d`, clean.

| ID | Workstream | Branch / worktree | Status | Tests (passed/failed/ignored) | Note |
|---|---|---|---|---|---|
| R | Review pass: `scode-service` + `scode-acp` trust boundary | merged `aa14200` | **done**: 0/2/5/10; 13 reproducers (ignored) | — | `research/notes/core-review-services.md` |
| F | Fix wave for the review findings (F01, F09 high; F02, F04, F10, F13, F15 medium; F11, F12, F14 low) | merged `7052a3d` | **merged** 10/10 | root 1389/0/13; acp 71/0/1; clippy 0; fmt clean | `research/notes/core-review-services.md` §Fix wave |
| 0 | Baseline audit | `master` | **done** | 1105/0/10; clippy 0; fmt clean | `~/cache/scode-baseline.log`; Landlock ABI 6, seccomp, memfd OK; cgroup memory.max EPERM from shell |
| 1 | `scode-app::classify()` universal resource router | merged `2ee27a1` (verified `1d85b2f`) | **merged** | 1115/0/10 workspace; clippy 0; fmt clean; p95 0.0091 ms | `research/notes/core-classify.md` |
| 2 | `crates/scode-service` (`scode-ipc/v1`, supervisor, locator, sandbox) + `ServiceLifecycle.tla` | merged `5c87f20` | **merged** | 1153/0/11 workspace; clippy 0; fmt clean; TLC 6/6; Landlock ABI 6 enforced; cgroup EBUSY (memtag-only) | `research/notes/core-service.md` |
| 3 | `services/scode-pdf` (darkline reader-core + export + memtag, 14 fuzz seeds) | merged `37af0ef` (verified `b1c7322`) | **merged** | root 1158/0/11; service 121/0/1; 14/14 seeds; PSS slope −10.8 KiB/cycle; idle 0 ticks; cancel 1 ms | `research/notes/core-pdf.md` |
| 4a | `services/scode-archive` (ZIP) | merged `98b3ead` | **merged** | 31/0/1 (service ws, kache-free); clippy 0; fmt clean; bomb refused 228 µs; PSS slope 0.0 KiB/cycle | `research/notes/core-archive.md` |
| 4b | `services/scode-img` (> 24 MP / exotic tiled renderer) | merged `96e241b` | **merged** | 31/0/1 (service ws, kache-free); clippy 0; fmt -p clean; 24 MP open = 96.4 MiB PSS; idle 0 ticks | `research/notes/core-img.md` |
| 4c | `services/scode-git` (gitublo + comonad parsers, notify, 0 polling) | merged `cf96729` | **merged** | 56/0/1 (service ws, kache-free); clippy 0; fmt clean; idle 0 ticks/3 threads; PSS slope −0.3 KiB/cycle | `research/notes/core-git.md` |
| 5a | `crates/scode-vim` (C1, opt-in, default off) | merged `4410ba8` + `550d3d3` + `5bde475` | **merged** | 1322/0/12 workspace; clippy 0; fmt clean; 163 tests; 6.9 µs/key p50; proptests 25/25 fresh seeds | `research/notes/core-vim.md` |
| 5b | `services/scode-acp` (lane wire, 0 warm agents, trust gate) | merged `856c48e` | **merged** | 55/0/1 (service ws, kache-free); clippy 0; fmt clean; TLC 8/8; idle 0 ticks/0 agents | `research/notes/core-acp.md` |
| 6a | `crates/scode-ext` C4 core (capability algebra, manifest, receipts, runner, MCP, wasmtime behind `wasm`) | merged `95fe16c` | **merged** | root 1363/0/12 (no wasmtime); `--features wasm` 50/0; clippy 0; fmt clean; RPC p95 15 µs | `research/notes/core-ext.md` |
| 6b | `services/scode-ext-host` lazy C4 host process (FD-only `.scx`, epoch ticker, exits when 0 active) | merged `5496fe4` | **merged** | 26/0/1 (service ws, kache-free); clippy 0; fmt clean; cold 2.6 ms; RPC p95 162 µs; idle 0 ticks | `research/notes/core-ext-host.md` |

Merged results and measured numbers: `research/notes/ROOT-CORE-SUMMARY.md` §14 onward.

## Audit v3 fix pass (2026-12-24, orchestrator `t1fs`; `/home/thragg/cache/audit-opus.md` @ `master` `daaa30d` → HEAD `f9af1d0`)

| ID | Workstream (owned files) | Merge | Findings | Tests (passed/failed/ignored) | Note |
|---|---|---|---|---|---|
| 1 | `fix-app-save` (`scode-workspace`, `scode-app` save/open/reload/settings) | `bc88794` | H1+M5, H2, M1–M4, M6, M7, M48, 9 LOWs | ws+app 551/0/5 | `audit-v3-fix-app-save.md` |
| 2 | `fix-lsp-search` (`scode-lsp/-search/-doc/-index`, `app/{features,search}.rs`) | `657824f` | H16 (+H2 closed-file guard), H17, M49, M50, M33, M34, LOWs; 1 LOW disproved | 5 crates 782/0/8 | `audit-v3-fix-lsp-search.md` |
| 3 | `fix-service` (`scode-service`) | `b33cab9` + `e1f086b` | H3, M8–M15, 4 LOWs; hide-timer LOW not reproduced; M16 deferred | 102/0/1 | `audit-v3-fix-service.md`, `core-audit-v3-BLOCKER.md` |
| 4 | `fix-vim` (`scode-vim`) | `6a81094` | H15, M35–M43, M45–M47, LOWs; M44 not reproduced | 191/0/1 + `vim_properties` green | `audit-v3-fix-vim.md` |
| 5 | `fix-git` (`services/scode-git`) | `987df59` | C1, H3 git side, H5, Imp #3, 4 LOWs | 72/0/1 | `audit-v3-fix-git.md` |
| 6 | `fix-acp` (`services/scode-acp`) | `9bb2283` | H8, H4+M18, H7, H6 (protocol change), H3 caps, M17 (half), M19, M20, LOWs | 103/0/1 | `audit-v3-fix-acp.md` |
| 7 | `fix-pdf` (`services/scode-pdf`) | `8befc9e` | H12, H13 (reproduced with crafted PDFs), H14+Imp #5, H3, M26–M30, 4 LOWs | 141/0/1 | `audit-v3-fix-pdf.md` |
| 8 | `fix-ext` (`scode-ext`, `services/scode-ext-host`) | `8a3838c` | M31, M32, Imp #4, 3 LOWs; `scope` deferred | ext 41/0/0 + wasm 54/0/0; ext-host 36/0/1 | `audit-v3-fix-ext.md` |
| 9 | `fix-img-archive` (`services/scode-img`, `-archive`) | `f9af1d0` | archive H10, M21–M23, H3, Imp #6, 2 LOWs; img **H11 + H3 only** — M24, M25, 6 LOWs open | archive 41/0/1; img 35/0/1 | `audit-v3-fix-img-archive.md` |

Closing gate at `f9af1d0`: `ROOT-CORE-SUMMARY.md` §16.1 (root 1 494 / 0 / 12 + wasm 54 / 0 / 0; services 428 / 0 / 6;
**1 935 unique passed, 0 failed**; clippy `-D warnings` 0 and fmt clean in every workspace; TLC 8/8).

## Audit v3 follow-up pass — paused (2026-12-24, orchestrator `t1fs`; handoff in `research/notes/HANDOFF-STATE.md`)

| WS | Branch / merge | Done | Tests (own gate) | State |
|---|---|---|---|---|
| F3 ext-scope | merged `d3b17c4` | consent scope enforced (linear matcher), 16 KiB guest err cap, `skippedReasons` | ext 51/0/0 + wasm 66/0/0; ext-host 44/0/1 | on `master` |
| F2 svc-m10-m16-m17 | merged `534b1f7` | M10 Option 1 (BLOCKER resolved), M16 `cancel_scope`, M17 `pgid`/`pgid_clear` notices + group kill, acp wired | service 122/0/1; acp 107/0/1 | on `master`; **open bug**: `child.rs:552` `cancelled: 2` double count (git `watch.rs:245`, ext-host `host_suite.rs:597`/`:747` red) |
| F1 img-rem | `fix/img-rem` @ `2b5bb45` | M24, M25, LOWs a–e (f already `E_PARSE`) | 57/0/1 | ready to merge (gate alone) |
| F4 docs-tla-sync | `fix/docs-tla-sync` @ `aaf1f8b` | docs + `ServiceLifecycle.tla`/`AcpApproval.tla` synced (+8 inv), owner decision row 72 | TLC 8/8, 21/21 mutations | ready to merge |

Fork `hmziqagent/scode`: `audit-v3-fixes` = `master`, `fix/img-rem`, `fix/docs-tla-sync`; Draft PR https://github.com/SuperNSH/scode/pull/2.
Remaining before "0 deferred": fix the `cancelled` double count → re-gate git + ext-host → merge `fix/img-rem` (alone) → merge `fix/docs-tla-sync` →
full gate + TLC 8/8 → §16.5 closing numbers → mark PR ready → report. Last fully green `master`: `f9af1d0` (1 935 unique passed / 0 failed / 18 ignored, TLC 8/8).
