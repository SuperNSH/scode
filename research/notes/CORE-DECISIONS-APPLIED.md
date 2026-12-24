# Core decisions applied — owner decisions D1–D15 (2026-12-23)

| | |
|---|---|
| Status | decided by the owner (`hmz-m3-max/t39b`, approved by user); D2, D10(e), D11, F06 **implemented on `core/followup`** (follow-up pass 2026-12-23, see "Follow-up pass" below); other follow-ups in progress |
| Owner | orchestrator (`pi zai/glm-5.4`, terminal `t1d7`) |
| Last updated | 2026-12-23 |
| Depends on | `research/notes/ROOT-CORE-SUMMARY.md` §15.2 (the decision table), §14.0–§14.11 (the workstreams) |

Rules carried over from the pass: **no UI** (no `nsh.json`, `src/`, `App.tsx`, `ext/scode-native`), `docs/` untouched
(doc amendments are listed below for the owner), kache-free verification (`RUSTC_WRAPPER=/usr/bin/env`), proptests on
fresh seeds (25×) before a merge is called verified.

| # | Decision | Applied as | Status |
|---|---|---|---|
| D1 | Text/binary boundary | **(a)** keep the editor's 8 192-byte NUL sniff (`gaps.rs BINARY_SNIFF_BYTES`); `w32_gaps` g4/g8 unchanged | decided, no change |
| D2 | `classify` details | `OversizeReason::UnknownDimensions` for a standard/exotic format whose dimensions are not in the 64 KiB head; `imagesize` trimmed to the formats `ImageFormat` models (ASCII PNM/HDR fall back to text because their parsers are no longer compiled) | implemented (`764213f`, follow-up pass) |
| D3 | Memory-bomb containment | **(a)** memtag-only on usr1 for dev/headless; **(b)** systemd `Delegate=`/`Slice=` recorded as a Linux production-packaging requirement (W94) | decided, no code change |
| D4 | Long results | **(a)** cursor-based paging over the one-reply wire (no server-push frames) | decided, no change |
| D5 | Long-poll vs other ops | **(a)** `cancel`/`watch` must not block other ops in `scode-git`/`scode-acp` (second worker or main-thread answering in `scode-service::child`) | **deferred → follow-up F-1** |
| D6 | Panel services unsandboxed | **(a)** accept with trust-gate docs (`core-git.md`, `core-acp.md` security review); **(b)** Landlock read-only grant deferred to the hardening pass | decided; **(b) → F-2** |
| D7 | Host glibc arenas | **(a)** recommend `mallopt(M_ARENA_MAX, 1)` / `MALLOC_ARENA_MAX=1` at app startup — recorded for the bridge wave | recorded → F-3 (bridge) |
| D8 | `scode-vim` floors and gaps | **(a)** `VimDoc::line_slice -> Cow<str>` + linear `ShadowDoc::edit` for large batches, **(b)** insert-session coalescing documented for the bridge, **(c)** `is_dirty` on `VimDoc`; **(d)** grammars deferred | **(a)/(c) → F-4; (b) → F-3 (bridge doc); (d) → F-5** |
| D9 | Licence allowlist | CC0-1.0 allowed **specifically for `notify`** (in the root graph since W5); to be written into Decision 71 / `cargo-deny` | recorded → F-6 (docs, owner) |
| D10 | `scode-ext` schema | keep the 7 PRD 070 §4 codes; **(b)** reconcile manifest keys toward PRD §5 (`id`/`contributes`/`activation`/`entry`) **→ F-7**; keep `.scx` flat v1; **enforce** `editor.decorations`/`editor.diagnostics ⇒ editor.read` (already enforced); **(e)** add `E_TIMEOUT` to `scode-proto` and use it where timeouts mapped to `E_CANCELLED` | (e) implemented (`c9f7327` proto, `18a795c` sites); (b) deferred |
| D11 | Extension-host budgets | **(a)** epoch deadline ≈ 2× fuel time (call deadline 50 → 120 ms) so `fuel` vs `epoch` faults are deterministic on a quiet machine | implemented (`f4cb7ac`); measured numbers below |
| D12 | `.scx` stream resync | **(a)** the app closes + respawns the host on a refused container header (documented); length-prefixed framing deferred | decided; framing → F-8 |
| D13 | Signing | keep the fail-closed `Ed25519Verifier` stubs until the owner provisions release roots | decided, no change |
| D14 | Review lows | **F06 fixed** (verify `fstat`/seals on the received shm fd before handing it over); the other 10 lows stay logged in `core-review-services.md` | F06 implemented (`a9f76c9`) |
| D15 | Harness | kache-free verification (`RUSTC_WRAPPER=/usr/bin/env`, scripts `~/cache/scode-verify*.sh`, `~/cache/scode-final-verify.sh`) and 25× fresh-seed proptest loops are the standard | applied throughout |

## Licence allowlist / `deny.toml` (from the verify audit; no `docs/` edit)
Decision 71's "MIT / Apache-2.0 only" is true of every *adapted component* row in `THIRD_PARTY_NOTICES.md` (44 rows) but
not literally of the lock files. Permissive exceptions a `deny.toml` must name explicitly: `notify` CC0-1.0 (D9);
`wasmtime`/`cranelift` `Apache-2.0 WITH LLVM-exception`; Zlib / BSD-2-Clause / BSD-3-Clause / Unicode-3.0 crates (e.g.
`miniz_oxide` Zlib OR MIT OR Apache-2.0, `seccompiler` BSD-3 OR Apache-2.0, `zerocopy`, `unicode-ident`); PDF assets:
Foxit/PDFium BSD-3 base-14 fonts, CC0 ICC profiles, one Unlicense shader file under `services/scode-pdf/vendor/`. No
copyleft beyond file-level MPL-2.0 where present; zero datum/giallo/unrar/Rune/ink/render-gpu/wgpu/nsh-* code or deps.
→ **F-6**: author `deny.toml` (licenses allow = MIT, Apache-2.0, MIT OR Apache-2.0, BSD-2/3, Zlib, Unicode-3.0, CC0-1.0
(`notify` only), Unlicense (vendor assets only), Apache-2.0 WITH LLVM-exception) and wire it into CI.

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

## Follow-up pass (2026-12-23, branch `core/followup`, worktree `scode-wt-followup`)
Five commits on top of `6fc786c`, one per item: `c9f7327` (D10e proto) → `18a795c` (D10e sites) → `a9f76c9` (F06) →
`f4cb7ac` (D11) → `764213f` (D2). Verification counts: `research/notes/ROOT-CORE-SUMMARY.md` §15 "Follow-up pass".

### D10(e) — `E_TIMEOUT` sites (commit `18a795c`)
| Site | Before | After | Unchanged |
|---|---|---|---|
| `crates/scode-service/src/supervisor.rs` request deadline | `E_CANCELLED "deadline"`, detail `deadline:<ms>` | `E_TIMEOUT "deadline"`, detail `deadline:<ms>`; quarantine reason `deadline <ms> ms` | user cancel, `service closed`, `service exited`, `supervisor dropped`, generation bump → `E_CANCELLED` |
| `crates/scode-ext/src/runner.rs` `Fault::to_error` | `fuel`, `epoch`, `limit` → `E_CANCELLED` | `epoch` → `E_TIMEOUT`; `fuel`, `limit` → `E_CANCELLED` (a compute budget, not a clock) | `memory`/`denied` → `E_PERMISSION`, `protocol` → `E_PARSE` |
| `services/scode-acp/src/turn.rs` agent handshake deadline | `TurnError::Cancelled` | new `TurnError::Timeout` → `TurnOutcome::Failed` with `E_TIMEOUT` (turn status `error`, not `cancelled`) | every other `TurnError::Cancelled` (kill, exit, user cancel) |
| `services/scode-git/src/git.rs` 10 s runner wall deadline | `E_IO "git …: deadline"` | `E_TIMEOUT` | 64 MiB output cap → `E_UNSUPPORTED` |
| `services/scode-ext-host` | fault codes come from `Fault::to_error`; `cancel` → `E_CANCELLED` | same; **found by the new mapping:** a cancelled in-flight call is stopped by an epoch push, so its trap was recorded as an `epoch` fault and only read as `E_CANCELLED` because `epoch` mapped there. `call` now answers `E_CANCELLED "cancelled"` / `cancelled while in flight` when the generation was cancelled (as `event` already did) | `cancel` → `E_CANCELLED` (`cancel_mid_call_answers_e_cancelled` green) |
| `services/scode-pdf`, `scode-archive`, `scode-img` | no change | no change | pdf: user `cancel` and the memory cap stay `E_CANCELLED` (asserted in `lifecycle.rs`); archive/img tests assert no deadline code |

Tests updated to the new code **and** the unchanged detail: `fault_suite` `f1` (`Timeout`, `"deadline"`, `deadline:300`),
`review_supervisor` `c3` (`deadline:500`) / `c8` (`deadline:200`) / `c9` (allowed set), `wasm_host` epoch (`Timeout`,
`extension fault: epoch`), ext-host `epoch_fault_*` (`Timeout`, reason `epoch`), acp `--hang` + 500 ms (`Timeout`,
`deadline:500`), acp `review_acp` `TurnError::Timeout → E_TIMEOUT`.

### F06 — received shm fd verification (commit `a9f76c9`)
`scode_service::ipc::verify_shm_fd(fd, len)` (`crates/scode-service/src/channel.rs`), called in the supervisor `read_loop`
before an `ok` reply with `pixels: shm` is delivered: `rustix::fs::fstat` must report `FileType::RegularFile`,
`st_nlink == 0`, `st_size == len` (the header's `shm.len`), and `fcntl(F_GET_SEALS)` must include
`F_SEAL_SEAL`, `SEAL_SHRINK`, `SEAL_GROW`, `SEAL_WRITE`; every fd attached to the frame is checked. Any failure → the fd
is dropped and the frame is `Fault::Protocol("shm slot is not a sealed memfd: shm slot <reason>")` → the waiter gets
`E_PARSE` with that message and the service is quarantined.
- **Seals:** rustix 1.1.6 has the safe `rustix::fs::fcntl_get_seals` (used). **Gap:** it does not re-export the
  `SealFlags` type from `rustix::fs`, so the required mask is the UAPI value `0x1 | 0x2 | 0x4 | 0x8` (`REQUIRED_SEALS`,
  with a `why:` line) rather than named constants; no unsafe code (`#![forbid(unsafe_code)]` intact).
- Tests: 3 unit tests in `channel.rs` (sealed memfd of the announced length passes / wrong size refused; unsealed and
  write+shrink+grow-sealed-but-not-`SEAL_SEAL` memfd refused; pipe and linked file refused); `c5` reproducer un-ignored
  and now asserts `E_PARSE "shm slot is not a sealed memfd: shm slot is a linked file"` + quarantine + reaped; the
  positive `shm-pixels` test (`fault_suite`) is unchanged and green.

### D11 — epoch deadline 120 ms (commit `f4cb7ac`)
`Limits::CALL_DEADLINE_MS = 120` (was 50); `editor.read` 200 ms, activation 500 ms / kill 2 s, `EPOCH_TICK_MS` unchanged;
`Limits::validate` additionally refuses `editor_read_deadline_ms < epoch_deadline_ms`. `runner::DEFAULT_CALL_DEADLINE_MS`
(50) is the backend-agnostic `limit` watchdog, not a `Limits` field, and is unchanged.
Measured (debug-profile host, dev profile, `MALLOC_ARENA_MAX=1`, quiet machine, one run each; "wall" is the host-side
`Instant` around the request; the ticker advances 10 ms at a time):
| Case | Wall | Fault / code |
|---|---|---|
| `fuel_loop.wat`, default budgets (50 M fuel, 120 ms) | **49.3 ms** | `fuel` / `E_CANCELLED` (deterministic now: asserted) |
| `fuel_loop.wat`, epoch widened to 1 000 ms (`fuel_fault_*`) | 53.9 ms | `fuel` / `E_CANCELLED` |
| `epoch_blocked.wat`, default budgets | **132.8 ms** | `epoch` / `E_TIMEOUT` (120 ms budget + 10 ms tick granularity) |
| `fuel_loop.wat`, default budgets, **while a full root workspace compile ran on the machine** | not recorded (≈ 120 ms) | `epoch` / `E_TIMEOUT` — the guest loop was CPU-starved past the deadline |
why: the last row is the honest limit of D11 — `fuel` vs `epoch` is deterministic only when the host gets the CPU; a
loaded machine can still report `epoch` for a tight loop. The tests therefore assert `fuel` only in the default-budget
test on a quiet machine, and the `epoch_fault_*` tests assert reason `epoch` + `E_TIMEOUT` within ≤ 2 s.

### D2 — `classify` (commit `764213f`)
`OversizeReason::UnknownDimensions` (serde tag `classified:OversizedOrExoticImage` unchanged; `describe()` →
`"<Format> image, dimensions not in the first 64 KiB"`); `ImageHeader::into_kind` returns it whenever `width`/`height`
is `None`, standard or exotic (previously `Bytes` when the file was over the byte cap, else `Exotic`).
`imagesize = { default-features = false, features = ["bmp","exr","gif","heif","ico","jpeg","png","psd","tiff","webp"] }` in
the root `Cargo.toml` and the identical list in `services/scode-img/Cargo.toml` (features verified against
`imagesize-0.15.0/Cargo.toml`; AVIF is `ImageType::Heif(Compression::Av1)`, no separate feature). New `w90` rows: a PNG
and a TIFF header without readable dimensions → `UnknownDimensions`; an ASCII PPM (P3) and a RADIANCE HDR header →
text. `scode-img`'s `Format` mapping compiled unchanged (its `_ => Format::Other` arm now has no reachable exotic
variants).

### Found outside the list (not fixed here)
`scode-vim` `vim_properties` on fresh seeds (25 runs): **9 green / 16 red**, always the same property
(`the_document_and_the_keymap_agree_after_random_insert_sessions`, `tests/common/mod.rs:120` "change 0..1 outside 0"),
seed `(" ", ["s", "<del>", "h", "<esc>", "d", "z."])`. Reproduced on the unmodified master tree (changes stashed, seed
persisted): pre-existing, independent of this pass; belongs to F-4 (scode-vim). The seed proptest auto-appended to
`crates/scode-vim/tests/vim_properties.proptest-regressions` was **not** committed (it would turn the root suite red
for a crate this pass does not own).
