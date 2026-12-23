# Core & services implementation — progress

| | |
|---|---|
| Status | **complete** — 8 workstreams + decision follow-up + post-audit fix pass merged and verified at `cc52d66` (root 1403/0/12; wasm 50/0 + clippy; vim_properties 25/25; services 349/0; TLC 8/8; **1 761 unique passed, 0 failed**); decisions in `CORE-DECISIONS-APPLIED.md`, follow-ups F-1…F-12 tracked there |
| Owner | orchestrator (pi `zai/glm-5.4`, terminal `t1d7`) |
| Last updated | 2026-12-23 |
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
