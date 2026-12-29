# core-ext-host — `services/scode-ext-host`: the lazy C4 WASM host process (WS6b)

| | |
|---|---|
| Status | done (separate Cargo workspace; root `Cargo.lock` untouched; 26 tests + 1 ignored, clippy/fmt green). **Audit v3 sync 2026-12-24:** D12 superseded, D16–D20 added below (36 passed / 0 failed / 1 ignored at HEAD `f9af1d0`, `research/notes/audit-v3-fix-ext.md`); **F3 sync:** D18 closed by D21–D23 (51 / 0 / 0 + wasm 66 / 0 / 0; ext-host 44 / 0 / 1 at `master` `d3b17c4`, `research/notes/audit-v3-fix-ext-scope.md`) |
| Owner | ext-host (pi subagent, `zai/glm-5.4`) → orchestrator t1d7; docs sync by `fix/docs-tla-sync` (2026-12-24) |
| Last updated | 2026-12-24 |
| Depends on | `docs/ARCHITECTURE-EXTENSIONS.md` §1/§2 row C4/§3/§5.2/§6/§9 (54, 56, 61), `docs/adr/0005-extension-runtime.md`, `docs/prd/070-extensions.md` §7/§8, `docs/prd/110-security.md`, `research/notes/core-ext.md` §6, `research/notes/core-service.md`, `crates/scode-ext` (`wasm`), `crates/scode-service` (`sandbox`) |
| Branch / worktree | `core/ext-host` @ `/home/thragg/nsh/scode-wt-exthost` (cut from `master` `0452050`) |

Verified = read or run in this worktree (paths relative to repo root). Assumed = stated as such. Every number
below was measured on `usr1` with the command next to it. Env for every shell: `PATH=…`,
`TMPDIR=$HOME/cache/tmp`, `CARGO_PROFILE_DEV_DEBUG=0`, `CARGO_TARGET_DIR=$HOME/cache/exthost-target`,
`CARGO_BUILD_JOBS=2`, `bash ~/cache/scode-build-guard.sh` before each cargo invocation. wasmtime 50.0.4 was
built once in debug (first `cargo check --all-targets`, 42 s wall — the registry cache was warm) and once in
release (`cargo test --release`, 4 m 37 s wall); the bench reused the release artifacts.

## 1. What landed (`services/scode-ext-host/`, 3 410 LOC by `wc -l` incl. tests, bench, fixtures)

| File | Role | Lines |
|---|---|---|
| `Cargo.toml` / `Cargo.lock` | `[workspace] members = ["."]`; package `scode-ext-host` with a **lib and a bin** (the lib is what the bench and the in-process tests link; the brief listed `main.rs` only — the bench needs a library target, recorded as deviation D7); `[profile.release] opt-level = 3, lto = "thin"`; 190 packages in the lock; `#![forbid(unsafe_code)]`, `#![deny(missing_docs)]` via `[lints.rust]` | — |
| `src/main.rs` | argv → `Options` (`--allow-unsigned`, `--sandbox [json]`, `--limits <json>`) → `LinuxSandbox.apply(&SandboxPolicy { font_dirs: vec![], .. })` **before `child::document()`** (exit 2 when the sandbox cannot be applied) → `child::run_concurrent(HostService::with_options(fd 0, options))`; exit 0 on EOF | 60 |
| `src/install.rs` | FD-only loading: fd 0 is a **stream of self-delimiting `SCX1` containers**, one per `install`, each read exactly once, in order, never re-read; the 16-byte header is validated (magic, manifest ≤ 256 KiB, component 1 B..20 MiB, signature ≤ 4 KiB) **before any body byte is read**; a short body is `E_PARSE`; then `Package::from_scx` | 150 |
| `src/service.rs` | the `Dispatch`: `install`, `activate`, `call`, `event`, `deactivate`, `document`, `receipts`, `status`, `close`, `selftest` (and `dev.panic` in debug builds started with `--allow-unsigned`); `PackageVerifier::{Ed25519, AllowUnsigned}`; `Options` + `LimitsDto` (`--limits`) | 880 |
| `src/epoch.rs` | the ticker — **the only thread this binary adds** (the `scode-service` loop owns main + worker) and the only place `Instant::now` / `SystemTime::now` appear: bumps `Host::bump_epoch(elapsed_ms)` every 10 ms while a call is in flight; the 2 s kill; the idle-exit countdown; otherwise `Condvar::wait` with no timeout | 290 |
| `src/document.rs` | the snapshot `editor-read` serves from (≤ 1 MiB, 0-based lines split at `\n`, UTF-8 byte columns, half-open range, `E_PARSE` on an inverted / split range); `DocumentHandle = Arc<Mutex<Option<Arc<Document>>>>` | 120 |
| `tests/host_suite.rs` | 17 tests through the real `Supervisor` (and two raw `Command` + socketpair spawns where a second writer or a stderr-free argv check is needed) | 770 |
| `tests/lifecycle.rs` | 7 tests + 1 `--ignored` 60 s variant | 250 |
| `tests/common/mod.rs` | `.scx` builders over the WAT fixtures, memfd "fd 0", supervisor wiring, `/proc` readers, raw spawn | 300 |
| `tests/fixtures/editor_read.wat` | the crate's `well_behaved.wat` shape, but `call` invokes `editor-read(0,0,1,0)` once and returns `{"text":"…"}` or the host's error string (the brief's "with the grant + `document` pushed → the guest reads the pushed range" needs a fixture that *returns* the read; the crate's `epoch_blocked.wat` loops on it) | 90 |
| `tests/fixtures/epoch_blocked.wat` | the crate's `epoch_blocked.wat` with `(memory.grow (i32.const 1000))` at `activate` instead of 48 pages: the guest's bump allocator consumes 16 B per host call, so at release speed the crate fixture exhausts a 3 MiB heap in ~10 ms and faults `protocol` (an out-of-bounds `memory.copy` inside the lowered import's `realloc`) **before** the 50 ms epoch deadline; with ~64 MiB it lasts ~1 s and the epoch wins | 90 |
| `benches/host_bench.rs` | divan rows `install_compile_2ms_component`, `activate`, `rpc_echo_66b`, `redact_event_1k` | 120 |

Dependencies: `scode-ext` (path, `wasm`), `scode-service` (path, `default-features = false`, `sandbox` →
`host`), `scode-proto`, `serde`, `serde_json`, `wasmtime `=50.0.4`` (see D8); dev: `wat`, `divan`, `rustix`.
`tokio` 1.55.0 is in `Cargo.lock` only as `wasmtime-wasi`'s non-optional dependency and is never named
(`grep -c "tokio" src/*.rs` → 0 outside a doc sentence; the source-scan test asserts `tokio::` is absent).

## 2. Design decisions and deviations from the brief

Each is a reading of the brief that had to be made; none changes a budget.

| # | Decision | Why |
|---|---|---|
| D1 | **Ticker bumps `elapsed_ms` ticks every 10 ms**, not `bump_epoch(1)` every 10 ms. | `scode-ext` counts deadlines in ms-ticks (`deadline_ms / EPOCH_TICK_MS`, `EPOCH_TICK_MS = 1`). One tick per 10 ms would turn every budget into 10× its wall time (50 ms → 500 ms) and let `fuel_loop.wat` exhaust its 50 M fuel (~46–58 ms measured) before `epoch_blocked.wat` could ever fault `epoch`. Batching keeps the budget semantics exact (deadline reached within 10 ms of the budget) and the wakeup rate at 100 Hz **only while a call is in flight** (calls shorter than 10 ms never wake it: `rpc_p95_*` asserts `epochTicks == 0` after 250 RPCs). |
| D2 | The ticker is woken by `enter()` (`notify_all` after the lock is dropped). | Found the hard way: without it the ticker could stay in its idle `wait` through a whole call (the notify of the previous request's `Serving` guard had already been consumed) → `epoch_blocked.wat` ran ~1 s until its own heap overflow and surfaced as `protocol`. `host_suite::epoch_fault_*` is the regression (fault `epoch` at 51 ms, debug and release). |
| D3 | **The countdown arms on a transition from > 0 active to 0**, not when a never-activated extension is merely installed. | The brief's idle test ("60 s with one installed-but-inactive extension → 0 ticks") and "exits when 0 active" only agree under that reading: an installed-but-never-activated extension keeps the host alive for the app (the supervisor's hide/30 s timer closes it); once anything has been activated, the last `deactivate` (or `close` of the last active one, or a fault that leaves 0 active) arms the 2 s exit. Any request served while the countdown runs **postpones** it by 2 s (so the reply is never lost and `status` polling is harmless); a new `activate` disarms it. |
| D4 | The compiled `Component` is the inactive registration; a store (and its linear memory) exists **only while activated**. | The brief says "one `Instance` registered inactive" and also "decoded memories are dropped on deactivate". An inactive instance holds its memory minimum (≥ 64 KiB) for nothing; `Runner<B>` owns its backend and offers no `into_backend`, so the instance cannot be taken out of a runner at deactivate. Install does a **trial instantiation** (import check + data-segment initialisers) and drops it; `activate` builds a fresh store under `Runner::new(&cap, …)` (≤ `MAX_LIVE = 8` active — which is also why the slot is taken at activation, not at install: the brief's 10 installs would otherwise exceed the cap). |
| D5 | fd 0 carries **a stream of containers**, one per `install`. | "10 installs" needs 10 packages on one fd; each `SCX1` header is self-delimiting, so each `install` consumes exactly one and the stream stays positioned. Consequence (tested): a container whose *header* is refused (bad magic, declared > 20 MiB, short header) leaves its body in the stream and every later `install` is `E_PARSE` — the app must restart the host after such a refusal; a container that is well-formed but invalid *inside* (bad manifest, unsigned, foreign import) is consumed in full and the stream stays usable. |
| D6 | A refused *header* is not seeked past; `install` reads the body only after the header passed. | No path, no `lseek` on fd 0 (a pipe would not support it anyway). "≤ 20 MiB, read once" holds per container. |
| D7 | `src/lib.rs` exists (the brief lists `src/main.rs` + four modules). | `benches/host_bench.rs` and the in-process `install.rs` unit tests need a library target; `main.rs` is a 60-line shell over it. |
| D8 | `wasmtime = "=50.0.4"` is a **direct** dependency (same version and the same five features as the root pin), contrary to "only through `scode-ext`". | `Installed { component: Component }` names the type; `scode-ext` does not re-export it and a `Box<dyn Any>` would still have to name it to downcast. Feature-identical ⇒ compiled once (the lock holds one `wasmtime 50.0.4`). Recorded in `THIRD_PARTY_NOTICES.md`. |
| D9 | `rustix` is a dev-dependency only. | The brief lists `rustix = "=1.1.6" (process, event)` as a dependency; nothing in `src/` needs it (`scode-service` already wraps poll, pipes and memfds), so it is used only for `memfd_create` of the test "fd 0". |
| D10 | `--limits <json>` argv knob (the `scode_ext::wasm::Limits` fields, `deny_unknown_fields`, validated by `Limits::validate`; malformed → exit 2). | The §8 budgets coincide for a tight loop: `fuel_loop.wat` burns 50 M fuel in 46–58 ms in both profiles, so whether `fuel` or `epoch` fires first is a coin flip (measured both ways in debug **and** release). To prove the `fuel` classification and stickiness deterministically the test widens the epoch budget to 1 000 ms; the default-budget path is covered by `default_budgets_stop_a_tight_loop_within_2s_*` (fault `fuel` or `epoch`, ≤ 2 s) and `cancel_mid_call_*`. |
| D11 | `--allow-unsigned` + `--sandbox` are independent; `selftest` answers only with `--sandbox` (what `launch.sandbox = true` passes). | Brief: "only with `--sandbox`". The sandbox itself is **always** applied (default empty policy) — a `--sandbox`-less host is sandboxed too, it just does not answer `selftest`. |
| D12 | `document { doc?, text, more? }`: **one frame up to `Limits.max_payload`**; `more: true` chunking kept as the compatible path. **Superseded 2026-12-24** (`research/notes/audit-v3-fix-ext.md` Imp #4): since `fix/service` the child loop carries `params` over the 64 KiB header cap in the frame payload (`Frame::with_json_field`, `payload_json`, `docs/ARCHITECTURE-EXTENSIONS.md` §5.2 rule 1), so a 1 MiB `text` arrives in one request (70–120 ms; was ≥ 33 × 32 KiB chunks). The original reading ("the child loop discards payloads, so a 1 MiB snapshot cannot arrive in one frame") was true at `0452050`. |
| D13 | `fault` in `status` is the reason (`fuel`, `epoch`, …) and `faultDetail` the detail. | The brief's tests compare fault reasons. |
| D14 | The host's `editor.read` **grant** refusal, relayed by a guest as its error string, is surfaced as `E_PERMISSION`. | `core-ext.md` R10 asked WS6b to surface the host's `denied:` refusal as such: when `op == "editor.read"` and the guest's error string contains `denied: editor.read not granted` (exact match, so a `no document` answer stays the guest's own `E_PARSE` error), the reply is `E_PERMISSION "editor.read not granted"`; `status.extensions[].editorReads == 0` proves the backend was never called. |
| D15 | `dev.panic` op: debug builds + `--allow-unsigned` only. | The brief asks for "a panicking dispatch → `E_INTERNAL` same id" through the real loop; the only honest way without a production backdoor is a debug-only op. Skipped (with a note) in the release run. |
| D16 | **Receipts are bound to the package bytes** (2026-12-24): `ConsentReceipt.digest = sha256:<hex>` of `manifest \|\| component`; `grants_for`/`capabilities_for` take the digest; `install` replies carry `digest`; a re-consent of the same bytes replaces the older receipt, other bytes under the same name/version are kept beside it; a re-install validates the new receipt before removing the working version. | Audit v3 LOW ("consent not tied to the package contents"): two different packages were indistinguishable in the receipt line; red → green in `research/notes/audit-v3-fix-ext.md` (`sha2` direct dep). |
| D17 | **Instantiation runs under the activation budget** (2026-12-24): the store's epoch deadline covers the install trial and `activate`, plus a wall check after `instantiate` for an embedder without a ticker; `scode_ext::wasm::INSTANTIATION_EPOCH_TICKS` no longer exists. | Audit v3 M31: a start function looping on host calls hung `install` 5.19 s → 559 ms `E_TIMEOUT` (`research/notes/audit-v3-fix-ext.md`); a tight loop is still `INSTANTIATION_FUEL` (47–73 ms). |
| D18 | **`scope`** (2026-12-24): at the audit v3 pass it was stored but not enforced (reproduced: `scope: "roots:/elsewhere/**"` still read `file:///proj/a.rs`); the owner decided the semantics (`/home/thragg/cache/audit-fix-followup-prompt.md`, F3) and `fix/ext-scope` enforced them (D21–D24). | Audit v3 LOW (`research/notes/audit-v3-fix-ext.md`); enforcement red → green in `research/notes/audit-v3-fix-ext-scope.md`. |
| D19 | A cancelled `event` broadcast keeps the extensions not yet visited (`skipped`); only the one in flight is `E_CANCELLED` and deactivated (2026-12-24). | Audit v3 M32 (`research/notes/audit-v3-fix-ext.md`). |
| D20 | Idle exit waits `REPLY_GRACE = 100 ms` after the last answer (2026-12-24). | Audit v3 LOW: the `Serving` guard drops before `child::run_concurrent` writes the reply (3/3 lost `E_TIMEOUT` replies → 0/3). |
| D21 | **Scope refusal, D14's sibling** (2026-12-24, F3): `EditorBackend::editor_read` asks the instance's `Scope` (`scode_ext::scope`) with the snapshot's uri and `workspaceId`; the guest gets `denied: scope <scope> does not cover <uri>` (or `… requires workspaceId <id>, the document carries none\|<x>`), and `call` surfaces it for `op == "editor.read"` as `E_PERMISSION "editor.read outside the granted scope"` with the text in the detail (`DENIED_BY_SCOPE`). **The `document` push is never refused for scope**: one snapshot serves every extension (R4), so refusing would let a `roots:` extension block a global one — reads fail per extension instead. `workspace:<id>` scopes gate `install`/`call`/`event` on an optional `workspaceId` param (a broadcast skips the target: `skippedReasons[id] == "scope"`); `roots:` never gates `call`/`event`. | Audit v3 follow-up F3 (`research/notes/audit-v3-fix-ext-scope.md`): 8 host scope tests + 2 property tests red → green; the protocol section there is the source for `docs/ARCHITECTURE-EXTENSIONS.md` §6.4. |
| D22 | `event` replies carry `skippedReasons: { id: inactive \| not_visited \| scope }` beside the unchanged `skipped` array (2026-12-24, F3). | Audit v3 follow-up 4 (the UI can tell the three apart without a protocol break). |
| D23 | A guest `err` string (`call` or `activate`) is kept up to `wasm::MAX_GUEST_ERROR_BYTES = 16 KiB`; the detail says `guest error string cut at <kept> of <real> bytes` (2026-12-24, F3). | Audit v3 follow-up 3 (a hostile guest could force a 100 KiB+ transient host allocation). |

## 3. The thread / ticker design

```
main thread   ── poll(socket, wake pipe) ── writes every reply (scode-service loop)
worker thread ── mpsc recv (idle) ── Dispatch::call → HostService (scode-service loop, lazily spawned)
ticker thread ── Condvar::wait (idle: no timeout, 0 wakeups)
```

* `Ticker::enter()` (RAII `InFlight`) marks a guest call in flight and **notifies**; the ticker then
  wakes every 10 ms, `bump_epoch(elapsed_ms)`, and checks the 2 s kill (a call in flight ≥ 2 s gets
  `bump_epoch(1_000_000)`, which traps the guest at its next epoch check — `status.kills` counts it).
  When the guard drops (`in_flight == 0`) the ticker clears `last_tick` and goes back to an untimed wait.
* `Ticker::serving()` (RAII) marks a request being served so the idle exit never pre-empts a reply;
  `set_active(n)` arms the countdown on the > 0 → 0 transition and disarms it for n > 0; `activity()`
  postpones an armed countdown by 2 s.
* On expiry the ticker thread calls `std::process::exit(0)`: the socket closes, the supervisor's reader
  sees EOF with no waiter → `finish` → `ServiceState::Closed`, reaped, no quarantine (tested).
* `Ticker::now_ms()` (monotonic, refreshed on every ticker wake) feeds `Runner::submit/poll`; the
  Runner's own watchdog is set to 2 000 ms so it never fires before the ticker's kill.
* `Ticker::wall_ms()` (`SystemTime` captured once at start + monotonic) stamps `ConsentReceipt.granted_at_ms`.
* `cancel { gen }` (answered by the `scode-service` main thread, free) fires the in-flight registration's
  canceller → `Ticker::interrupt()` pushes 1 000 000 ticks → the guest traps → the dispatch sees
  `is_cancelled(gen)` and answers `E_CANCELLED "cancelled"`; the extension is deactivated, not quarantined.

Proof of "awake only while a call is in flight": `idle_5s_*` / `idle_60s_*` (one inactive extension):
`utime+stime` 3 → 3 jiffies and `voluntary_ctxt_switches` 4 → 4 over 60 s (debug); 0 → 0 / 5 → 5 (release).
`rpc_p95_*`: 250 sub-millisecond calls, `status.epochTicks == 0`.

## 4. Exact commands and counts

| Command (in `services/scode-ext-host`) | Result |
|---|---|
| `cargo test --workspace` (debug) | lib **2** + host_suite **17** + lifecycle **7** = **26 passed, 0 failed, 1 ignored** |
| `cargo test --workspace -- --ignored --test-threads=1` | the 60 s idle test: **1 passed** (`cpu ticks 3 → 3, voluntary switches 4 → 4`) |
| `cargo test --release --test host_suite --test lifecycle -- --test-threads=1` (run twice: after the first release build and again after the last edit) | **17 + 7 passed, 0 failed, 1 ignored** (`panicking_dispatch_*` prints "skipped in release" and returns) |
| `cargo clippy --workspace --all-targets -- -D warnings` | 0 warnings |
| `cargo fmt --all -- --check` | clean |
| `cargo bench --workspace --bench host_bench` (release) | see §5 |
| root: `cargo check --workspace` (once, same target dir) | `Finished` (the 3 pre-existing `unused workspace dependency` notes only); `git diff Cargo.lock` empty |

## 5. Measured numbers vs S8 (PRD 070 §8 / §12)

| Measurement | Debug | Release | Budget | Method |
|---|---|---|---|---|
| Cold start (spawn → first reply to `status`) | 5.4 ms | **2.6 ms** | ≤ 150 ms ✓ | `lifecycle::cold_start_*`; `Instant::now` around `Supervisor::spawn` + one `status` |
| Service PSS at first reply | 18.5 MiB | 4.8 MiB | — | `/proc/<pid>/smaps_rollup` from the test |
| RPC p50 / p95, 200 `call("echo")`, 66 B payload, over the socket | 264 / 341 µs | **119 / 162 µs** | ≤ 2 ms p95 ✓ | `lifecycle::rpc_p95_*` (50 warm-up, then 200 timed `Supervisor::request`) |
| 10 installs + 5 activations over the socket | 287–366 ms | **27.7–31.6 ms** | ≤ 100 ms (release) ✓ | `host_suite::ten_installs_*`; debug asserts ≤ 2 s and reports the number (compile-at-install is ~20 ms per component in a debug-profile host) |
| Service `VmRSS` delta for the same | 12.3–12.7 MiB | 7.7–7.8 MiB | ≤ 64 MB ✓ | `/proc/<pid>/status` before the first install, after the 5th activate |
| Idle, one inactive extension, 5 s | ticks 3 → 3, voluntary 4 → 4 | ticks 0 → 0, voluntary 5 → 5 | 0 / 0 ✓ | `lifecycle::idle_5s_*`; threads = 3 (main + worker + ticker) |
| Idle 60 s (`--ignored`) | ticks 3 → 3, voluntary 4 → 4 | not run (assumed same as 5 s) | 0 / 0 ✓ | `lifecycle::idle_60s_*` |
| Last `deactivate` → reaped (self-exit, exit 0, `Closed`) | 2.01 s | 2.00 s | ≤ 3 s ✓ | `lifecycle::exits_0_within_3s_*`; an `activate` 0.1 s into the countdown keeps it alive past 2.5 s |
| EOF → exit 0 | 1.1 ms | 0.59 ms | < 250 ms ✓ | `lifecycle::eof_exits_0_*` (raw spawn, `shutdown_write`) |
| Host-side PSS slope, 20 × (spawn → install → activate → call → deactivate → reap) | 2.8 KiB/cycle | **2.7 KiB/cycle** | ≤ 64 KiB/cycle ✓ | `lifecycle::twenty_cycles_*`; service PSS per cycle 30.5–31.2 MiB debug / 12.0–12.4 MiB release |
| `cancel { gen }` mid-call → `E_CANCELLED` reply | 10–15 ms | 2.4 ms | — | `host_suite::cancel_mid_call_*` (raw socketpair, second writer); the host then self-exits 2.0 s later |
| Fuel fault (`fuel_loop.wat`, epoch widened to 1 s) | 52 ms | 45 ms | ≤ 2 s ✓ | `host_suite::fuel_fault_*` |
| Default budgets on `fuel_loop.wat` | 46–52 ms, `fuel` or `epoch` | 48 ms `fuel` (also measured `epoch` at 58 ms) | ≤ 2 s ✓ | `host_suite::default_budgets_*` |
| Epoch fault (`epoch_blocked.wat`, 1000-page heap) | 51.8 ms | 51.4 ms | ≤ 2 s ✓ | `host_suite::epoch_fault_*` |
| Memory fault (`memory_hog.wat`) | `E_PERMISSION fault: memory` | same | — | `host_suite::memory_fault_*` |

Bench (divan, release, 100 samples):

| Row | fastest | median | mean |
|---|---|---|---|
| `install_compile_2ms_component` (Cursor over one `.scx` → verify → compile → trial instantiate → receipt) | 2.263 ms | **2.419 ms** | 2.434 ms |
| `activate` (instantiate + `call_activate` + `deactivate`) | 48.1 µs | **52.8 µs** | 55.9 µs |
| `rpc_echo_66b` (in-process `call("echo", 66 B)`) | 2.9 µs | **6.2 µs** | 7.0 µs |
| `redact_event_1k` (34 fields, ~1 KiB, one grant) | 2.34 µs | **2.52 µs** | 2.65 µs |

## 6. What the brief asked for and how each item is covered

| Brief item | Where |
|---|---|
| FD-only `.scx` on fd 0, ≤ 20 MiB, read once; receipts in the reply, in-memory ≤ 1 024 | `install.rs`, `service.rs::install` (`{ id, name, version, grants, receipt }` — `receipt` is the NDJSON text of the receipts produced by this install, "" when the manifest requests nothing; `receipts {}` → `{ receipts, ndjson }`, `ReceiptLog` cap 1 024); `host_suite::install_activate_*`, `status_shape` (the NDJSON round-trips through `ReceiptLog::load_ndjson`) |
| Verifier: `NoVerifier` only with `--allow-unsigned` (stderr warning); default `Ed25519Verifier` stub → unsigned refused `E_PERMISSION` | `service.rs::PackageVerifier`, `verifier_from_args`; `unsigned_package_without_the_flag_*` (`"package is unsigned"`). Real roots remain an owner decision (core-ext R4) |
| `install {}` → verify → `compile_bytes` (safe) → `check_imports` → inactive | `service.rs::install`; `foreign_and_wasi_imports_*`; compile ≈ 2.4 ms release (bench) |
| `document { doc, text ≤ 1 MiB }` gated by `editor.read`, dropped on deactivate | `document.rs`, `service.rs::document` (refused `E_PERMISSION` while no installed extension holds `editor.read`); `editor_read_is_gated_*`, `document_over_one_mib_*`. The snapshot is per host and is dropped on every `deactivate` (and on `close` of an active extension): after a re-`activate`, `editor.read` answers the guest's `denied: no document` (asserted in `editor_read_is_gated_*`) |
| `activate { id }` 500 ms / kill 2 s; `call` 50 ms (200 ms `editor.read`), result ≤ 256 KiB; `event { id \| * }` redacted; `deactivate`; `receipts`; `status`; `close`; `cancel { gen }` free | `service.rs`; `epoch.rs` (kill = 1 000 000-tick push after 2 s in flight); `event_fields_are_redacted_*` (fields not written down in `field_capability` — e.g. a `diagnostics` field — are stripped for **every** extension: deny by default; `editor.diagnostics` has no governed field yet, so the brief's "without `editor.diagnostics`" case is proven as "unknown field stripped regardless of grants") |
| `runner::Runner` with one `Cap` (`MAX_LIVE = 8`) for latest-wins + sticky faults | `service.rs::drive` (`Runner<InstanceBackend>` per activation; latest-wins is moot on one worker thread — `submit` runs the call synchronously inside `Backend::start`, `poll` returns it — but the sticky `Fault`, the counters and the cap are the crate's) |
| Epoch ticker: the only added thread; `Instant::now` only here; 60 s idle → 0 ticks, 0 voluntary switches | `epoch.rs`; `lifecycle::idle_*`; `host_suite::source_keeps_one_clock_*` (scan: `Instant::now()`/`SystemTime::now()` only in `epoch.rs`, one `.spawn(` in `epoch.rs` and one in `service.rs` (the selftest thread), no `unsafe {`/`unsafe fn`, no `.deserialize(`, no `tokio::`, no `RLIMIT_AS`/`PDEATHSIG`) |
| Exits when 0 active: 2 s countdown, cancelled by `activate`, on expiry closes the socket (exit 0), supervisor reaps | `epoch.rs`, `lifecycle::exits_0_within_3s_*`, `close_of_the_last_active_*`, `install_activate_*` ("process gone", `Closed`, no quarantine) |
| No self-restart, replay, background compile, or cache beyond a deactivation | none exists: one ticker, one worker (scode-service), `Component` per install, store per activation |
| `selftest {}` only with `--sandbox`: read `/etc/hostname` EPERM, `UdpSocket::bind` EPERM, `/bin/true` EPERM, memfd ok, thread ok | `service.rs::selftest` → `host_suite::sandbox_selftest_*`: `read` = **EACCES** (Landlock answers `EACCES`, seccomp `EPERM`), bind/exec EPERM, memfd ok, thread ok — all `pass: true` |
| Bench rows; `THIRD_PARTY_NOTICES.md` row; this note | §5; one row appended |

## 7. Residuals and findings for the owner

* R1 **Fuel and epoch coincide at the §8 budgets.** `fuel_loop.wat`'s tight `br` loop exhausts 50 M fuel in 46–58 ms in both profiles; the epoch deadline is 50 ms. A host can therefore not promise which of the two faults a runaway loop reports (both are `E_CANCELLED`, sticky). Options: (a) accept (this note), (b) raise `epoch_deadline_ms` to ~2× the fuel time (≈ 100–120 ms) so `fuel` is the tight-loop fault and `epoch` the host-call-blocked fault, (c) lower the fuel. Not changed here (D10 gives a knob).
* R2 `epoch_blocked.wat` (crate fixture) is not usable as-is in a release-speed host: its bump allocator overflows the 48-page heap in ~10 ms. The service carries a 1000-page copy; the crate fixture should grow accordingly (root-crate edit, not done here).
* R3 A refused container header desynchronises the fd 0 stream (D5); the app must treat an `E_PARSE` from `install` as terminal for that host process (close + respawn). A length-prefixed framing on fd 0 would allow resync; not needed for the MVP's one-package-per-window flow.
* R4 The document snapshot is per host process and dropped on any `deactivate`; with two active extensions, deactivating one makes the app re-push before the other's next `editor.read` (the alternative — drop only at 0 active — was not chosen because the brief says "dropped on deactivate"). Since F3 (2026-12-24) the same fact — one snapshot for every extension — is why the `document` push is never refused for scope (D21): reads fail per extension instead.
* R5 `--limits` exists for tests and tuning; the production app should not pass it (defaults are the §8 budgets). `activation_kill_ms` is parsed and validated but the ticker's kill is the constant 2 s (`KILL_AFTER`), matching the default.
* R6 `status.threads` is the known count (3) — `/proc` is unreadable under the empty Landlock ruleset; the lifecycle tests read the real `Threads:` from outside (3).
* R7 `Ed25519Verifier` is still the stub: signed packages answer `E_UNSUPPORTED "no signing key"`; roots/revocations are an owner decision (core-ext R4).
* R8 `dev.panic` exists in debug builds started with `--allow-unsigned`; a release binary answers `E_PARSE unknown op`.
