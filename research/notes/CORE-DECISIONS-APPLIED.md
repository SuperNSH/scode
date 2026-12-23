# Core decisions applied — owner decisions D1–D15 (2026-12-23)

| | |
|---|---|
| Status | decided by the owner (`hmz-m3-max/t39b`, approved by user); follow-ups in progress |
| Owner | orchestrator (`pi zai/glm-5.4`, terminal `t1d7`) |
| Last updated | 2026-12-23 |
| Depends on | `research/notes/ROOT-CORE-SUMMARY.md` §15.2 (the decision table), §14.0–§14.11 (the workstreams) |

Rules carried over from the pass: **no UI** (no `nsh.json`, `src/`, `App.tsx`, `ext/scode-native`), `docs/` untouched
(doc amendments are listed below for the owner), kache-free verification (`RUSTC_WRAPPER=/usr/bin/env`), proptests on
fresh seeds (25×) before a merge is called verified.

| # | Decision | Applied as | Status |
|---|---|---|---|
| D1 | Text/binary boundary | **(a)** keep the editor's 8 192-byte NUL sniff (`gaps.rs BINARY_SNIFF_BYTES`); `w32_gaps` g4/g8 unchanged | decided, no change |
| D2 | `classify` details | `OversizeReason::UnknownDimensions` for a standard/exotic format whose dimensions are not in the 64 KiB head; `imagesize` trimmed to the formats `ImageFormat` models (ASCII PNM/HDR fall back to text because their parsers are no longer compiled) | implemented (this pass) |
| D3 | Memory-bomb containment | **(a)** memtag-only on usr1 for dev/headless; **(b)** systemd `Delegate=`/`Slice=` recorded as a Linux production-packaging requirement (W94) | decided, no code change |
| D4 | Long results | **(a)** cursor-based paging over the one-reply wire (no server-push frames) | decided, no change |
| D5 | Long-poll vs other ops | **(a)** `cancel`/`watch` must not block other ops in `scode-git`/`scode-acp` (second worker or main-thread answering in `scode-service::child`) | **deferred → follow-up F-1** |
| D6 | Panel services unsandboxed | **(a)** accept with trust-gate docs (`core-git.md`, `core-acp.md` security review); **(b)** Landlock read-only grant deferred to the hardening pass | decided; **(b) → F-2** |
| D7 | Host glibc arenas | **(a)** recommend `mallopt(M_ARENA_MAX, 1)` / `MALLOC_ARENA_MAX=1` at app startup — recorded for the bridge wave | recorded → F-3 (bridge) |
| D8 | `scode-vim` floors and gaps | **(a)** `VimDoc::line_slice -> Cow<str>` + linear `ShadowDoc::edit` for large batches, **(b)** insert-session coalescing documented for the bridge, **(c)** `is_dirty` on `VimDoc`; **(d)** grammars deferred | **(a)/(c) → F-4; (b) → F-3 (bridge doc); (d) → F-5** |
| D9 | Licence allowlist | CC0-1.0 allowed **specifically for `notify`** (in the root graph since W5); to be written into Decision 71 / `cargo-deny` | recorded → F-6 (docs, owner) |
| D10 | `scode-ext` schema | keep the 7 PRD 070 §4 codes; **(b)** reconcile manifest keys toward PRD §5 (`id`/`contributes`/`activation`/`entry`) **→ F-7**; keep `.scx` flat v1; **enforce** `editor.decorations`/`editor.diagnostics ⇒ editor.read` (already enforced); **(e)** add `E_TIMEOUT` to `scode-proto` and use it where timeouts mapped to `E_CANCELLED` | (e) implemented (this pass); (b) deferred |
| D11 | Extension-host budgets | **(a)** epoch deadline ≈ 2× fuel time (call deadline 50 → 120 ms) so `fuel` vs `epoch` faults are deterministic | implemented (this pass) |
| D12 | `.scx` stream resync | **(a)** the app closes + respawns the host on a refused container header (documented); length-prefixed framing deferred | decided; framing → F-8 |
| D13 | Signing | keep the fail-closed `Ed25519Verifier` stubs until the owner provisions release roots | decided, no change |
| D14 | Review lows | **F06 fixed** (verify `fstat`/seals on the received shm fd before handing it over); the other 10 lows stay logged in `core-review-services.md` | F06 implemented (this pass) |
| D15 | Harness | kache-free verification (`RUSTC_WRAPPER=/usr/bin/env`, scripts `~/cache/scode-verify*.sh`, `~/cache/scode-final-verify.sh`) and 25× fresh-seed proptest loops are the standard | applied throughout |

## Docs amendments the owner may want (not made here — `docs/` is untouched)
- PRD 030 §7 lists 11 `E_*` codes; `E_TIMEOUT` is now the 12th (`scode-proto`).
- PRD 070 §5 manifest keys (`id`/`contributes`/`activation`/`entry`) vs the implemented `name`/`contributions` (F-7).
- PRD 070 §8: epoch deadline 120 ms (D11); PRD 110 / Decision 71: CC0-1.0 for `notify` (D9); Linux packaging needs
  cgroup delegation for `memory.max` (D3).

## Follow-up list (tracked)
| id | Item | Where | Why deferred |
|---|---|---|---|
| F-1 | `child` loop: answer `cancel`/`watch` without blocking behind a pending long-poll (second worker or main-thread answering) | `crates/scode-service/src/child.rs`, `services/scode-git`, `services/scode-acp` | D5: not trivial; needs its own tests (one worker today) |
| F-2 | Hardening pass: Landlock read-only grant on the repo for `scode-git` (no seccomp — inherited across exec) | `services/scode-git` | D6(b) |
| F-3 | Bridge wave: `mallopt(M_ARENA_MAX, 1)` at app startup; insert-session coalescing of consecutive `EditBatch`es; persist ACP/ext receipts app-side | `research/notes/W42-bridge-plan.md` follow-up | D7, D8(b) |
| F-4 | `scode-vim` floors: `VimDoc::line_slice -> Cow<str>`; linear `ShadowDoc::edit` for 10k-change batches (search 4.8 ms / `:%s` 207 ms → budgets); `is_dirty` on `VimDoc` | `crates/scode-vim`, `crates/scode-doc` | D8(a)/(c): `scode-doc` perf work with its own red-first tests |
| F-5 | Grammars for the 12 deferred nsvim syntax-object tests | `crates/scode-languages` | D8(d) |
| F-6 | Write CC0-1.0 for `notify` into Decision 71 / `cargo-deny` config | `docs/`, `deny.toml` (owner) | D9 |
| F-7 | Manifest keys toward PRD 070 §5 (`id`/`contributes`/`activation`/`entry`) | `crates/scode-ext/src/manifest.rs` | D10(b): needs the PRD reconciled first |
| F-8 | Length-prefixed `.scx` framing on fd 0 for stream resync | `services/scode-ext-host` | D12 |
| F-9 | Real Ed25519 roots/revocations | `crates/scode-service` locator, `crates/scode-ext` verifier | D13 |
| F-10 | Review lows other than F06 | `research/notes/core-review-services.md` | D14 |
| F-11 | `epoch_blocked.wat` crate fixture heap too small for a release-speed host | `crates/scode-ext/tests/fixtures` | `core-ext-host.md` R2 |
| F-12 | Recursive work-tree watch through scode-index's ignore index for `scode-git` | `services/scode-git` | `core-git.md` residual |
