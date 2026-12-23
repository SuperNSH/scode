# core-ext — `crates/scode-ext`: C4 extension-host foundation (WS6a)

| | |
|---|---|
| Status | done (pure core; `wasm` feature off by default; nothing depends on the crate yet — M4) |
| Owner | ext (pi subagent, `zai/glm-5.4`) → orchestrator t1d7 |
| Last updated | 2026-12-23 |
| Depends on | `docs/ARCHITECTURE-EXTENSIONS.md` §1/§2 row C4/§3/§9 (54, 56, 61, 71), `docs/adr/0005-extension-runtime.md`, `docs/prd/070-extensions.md` §4/§7/§8/§12, `docs/prd/110-security.md`, `research/notes/ext-survey/{darkline-plugins,VeloFiles,comonad}.md`, `crates/scode-proto` |
| Branch / worktree | `core/ext` @ `/home/thragg/nsh/scode-wt-ext` (cut from `master` `4410ba8`) |

Verified = read or run in this worktree (paths relative to repo root; crate paths relative to `crates/scode-ext/`). Assumed = stated as such. Every number below was measured on `usr1` with the command next to it.

## 1. What landed (`crates/scode-ext`, 4 578 LOC by `wc -l` incl. tests, bench, WIT and fixtures)

| Module | Public API (sketch) | Ported / adapted from | Lines |
|---|---|---|---|
| `src/capability.rs` | `Capability` (7 PRD 070 §4 codes + `documents.read` legacy spelling), `authorize(requested, granted)` (set equality after legacy folding; over-grant **and** under-grant are `E_PERMISSION`, duplicates `E_PARSE`), `Capability::implies` (`editor.decorations`/`editor.diagnostics` ⇒ `editor.read`), `has`, `Event`/`EventKind`, `field_capability`, `redact_event(&mut event, grants) -> Vec<removed>` | darkline `crates/plugins` (code) | 503 |
| `src/manifest.rs` | `Manifest { name: ext.<reverse-domain>, version, api: "^1", capabilities, contributions { commands, decorations, diagnostics, status }, permissions: none }`, `Contribution::requires()`, `parse_manifest` (≤ 256 KiB, depth ≤ 16, strings ≤ 4 KiB, unknown keys refused, duplicate keys/capabilities refused, implications, contribution caps), `check_json` | darkline `manifest.rs` (code) | 539 |
| `src/receipt.rs` | `ConsentReceipt { extension, version, capability, scope, granted_at_ms, source: User\|Policy }`, `ReceiptLog` (≤ 1 024, re-consent replaces, `revoke`, `append_ndjson`/`load_ndjson` ≤ 1 MiB, lines ≤ 4 KiB, `LoadStats { loaded, skipped, overflowed }`), `Package { manifest_bytes, component_bytes, signature }`, `to_scx`/`from_scx` (v1 container), `Verifier`, `NoVerifier`, `Ed25519Verifier` (stub) | VeloFiles `trust.rs` (idea), PRD 070 §7 | 628 |
| `src/runner.rs` | `Runner<B: Backend>` (`submit(req, now_ms)`, `poll(now_ms)`, `re_enable`), `Backend { start, poll, cancel }`, `Cap::acquire() -> Slot` (RAII, `MAX_LIVE = 8`, owned not static), `Fault { reason, detail }` sticky, `Counters { calls, replaced, faults, last_ms }` | darkline `instance.rs` + `native.rs` (code) | 477 |
| `src/mcp.rs` | `Tool`, `Call`, `Reply::{Content, Error}`, `typed(schema, &mut args)`, `Failure::{Busy, Panicked, TooLarge}`, `Backend`, `Incoming`/`Outgoing`/`Transport`, `Limits { max_request_bytes, max_replies_in_flight, max_result_bytes }`, `Server::step`, `serve`, `MemoryTransport`, `Capped` | darkline `crates/mcp/src/lib.rs` (code) | 858 |
| `src/wasm/mod.rs` + `wit/scode-host.wit` | `Limits` (fuel 50 M, call 50 ms, `editor.read` 200 ms, 1 024 pages default / 4 096 max, activation 500 ms / kill 2 s, `empty_wasi`), `Host::{new, compile, compile_bytes, check_imports, imports, bump_epoch}`, `Instance::{new, activate, deactivate, call, on_event, fault, re_enable, …}`, `HostBackend::editor_read(start_line, start_col, end_line, end_col)` gated by `editor.read`, `MemoryLimiter` | scode (wasmtime 50.0.4) | 524 + 23 WIT |
| Tests | 36 unit + 4 proptest (`tests/props.rs`, 94) + 1 zero-idle (`tests/zero_idle.rs`, 84) + 9 wasm (`tests/wasm_host.rs`, 322) | — | 500 + the `#[cfg(test)]` blocks inside each module |
| Fixtures | `tests/fixtures/{well_behaved,fuel_loop,epoch_blocked,memory_hog,foreign_import,wasi_import}.wat` — text **components** importing `scode:host/host@1.0.0` | — | 359 |
| Bench | `benches/ext_bench.rs` (divan): `authorize_1_grant`, `manifest_parse_8k`, `receipt_log_append`, `redact_event_document`; `wasm` rows `wasm_cold_instantiate`, `wasm_rpc_roundtrip`, `wasm_activate` | — | 136 |

Workspace wiring: `crates/scode-ext` added to `members`; `[workspace.dependencies]` gained `scode-ext`, `wasmtime = "=50.0.4"` (`default-features = false`, features `runtime, std, cranelift, component-model, async`), `wasmtime-wasi = "=50.0.4"` (`default-features = false`, `p2`), `wat = "=1.261.0"`. `Cargo.lock` grew by 76 packages (all under the `wasm` feature; the root build without it does not compile them — see §4). `THIRD_PARTY_NOTICES.md` gained 8 rows.

Non-wasm invariants (enforced by `tests/zero_idle.rs`): `/proc/self/task` count unchanged across 10 000 `authorize` calls; source scan of `src/` minus `src/wasm/` for `thread::spawn`, `std::thread`, `static` (non-`&'static`), `Instant::now`, `SystemTime::now`, `unsafe` — all absent. `#![forbid(unsafe_code)]` and `#![deny(missing_docs)]` hold crate-wide; the `bindgen!` output sits in a private module with `#[allow(missing_docs)]` (generated code).

## 2. Adaptation list (what changed vs the sources, and why)

1. **Capability codes.** The brief says "the 21 capability codes (port)"; those are darkline's PDF plug-in codes. scode's domain is PRD 070 §4: `editor.read`, `editor.decorations`, `editor.diagnostics`, `fs.read`, `config.read`, `ui.status`, `ui.output`, plus the `documents.read` namespace spelling folded into `editor.read` (the darkline `output.text ≡ export.text` rule). The algebra is the port; 14 PDF codes were not invented into scode. **Deviation flagged for the orchestrator.**
2. **Implications.** darkline: `gpu.offscreen` ⇒ `canvas.shader`. scode: `editor.decorations` and `editor.diagnostics` ⇒ `editor.read` (a decoration or diagnostic extension cannot compute anything without reading). Not written in PRD 070; recorded here as a proposal.
3. **Manifest schema.** Brief: `name` (`ext.<reverse-domain>`), `version`, `api: "^1"`, `capabilities`, `contributions { commands, decorations, diagnostics, status }`, `permissions: none`; unknown keys refused. PRD 070 §5 writes `id`/`contributes`/`activation`/`entry`; those keys are rejected by this validator until the PRD and the brief are reconciled (residual R1). Caps per the brief: 256 KiB manifest (PRD §5 says 64 KB — residual R2), depth 16, strings 4 KiB; 256 contributions, 16 capabilities, 64-byte ids.
4. **Duplicate keys.** `serde_json::Value` collapses duplicate object keys, so the typed pass re-parses the text (`serde_json::from_str::<Manifest>`), which rejects `duplicate field`.
5. **Redaction.** darkline redacts a fixed `Event` struct per field. scode: `Event { kind, fields: BTreeMap<String, Value> }` with a table `field_capability(key)`; **unknown keys are always redacted** (deny by default), so a new host field is invisible until someone writes down the capability that covers it. Property-tested: no emitted key without a covering grant.
6. **Runner.** No `Instant::now`, no static `LIVE`: time is a `now_ms` argument on `submit`/`poll`; the cap is an owned `Cap` (one per host process) with an RAII `Slot`. The darkline 250 ms transport deadline became a per-runner `deadline_ms` (default 50, `editor.read` 200). Fault reasons: `fuel`, `epoch`, `memory`, `denied`, `protocol`, `limit`, `script`, `unavailable`.
7. **MCP.** darkline's `serve` spawns a worker pool, a progress thread and uses `std::thread::scope`; the port is a step-wise `Server::step()` on the embedder's thread with `catch_unwind` per call, a `max_replies_in_flight` cap answered with `Failure::Busy` (no queue), and `max_result_bytes` → `Failure::TooLarge`. No HTTP/WS/stdio transports; `MemoryTransport` + `Capped` for tests and in-process agents. Progress notifications, roots and `_meta` passthrough other than `Call::meta` are not carried (residual R3).
8. **Receipts.** VeloFiles binds approval to a SHA-256 of the package inventory; this crate has no hash dependency, so `ConsentReceipt` binds `extension + version + capability + scope` and the `Package` carries the exact `manifest_bytes || component_bytes` a signature covers. No cryptographic fingerprint in v1 (residual R4). `Ed25519Verifier::verify` is `E_UNSUPPORTED "no signing key"` (no crypto dep) — the shape is fixed; the roots and the verifier arrive with WS6b.
9. **`.scx` v1 container.** PRD §7 says "zstd tar"; this crate defines a flat container: `"SCX1" | u32le manifest_len | u32le component_len | u32le signature_len | manifest | component | signature` (component ≤ 20 MiB, signature envelope ≤ 4 KiB, length lies and trailing bytes refused). zstd/tar is deferred to WS6b (residual R5).
10. **Errors.** `scode-proto` has no `E_TIMEOUT`; deadline/fuel/epoch faults map to `E_CANCELLED`, memory/denied to `E_PERMISSION`, protocol to `E_PARSE`, unavailable to `E_UNSUPPORTED` (residual R6).
11. **WIT shape.** `editor-read(range: editor-range)` became `editor-read(start-line: u32, start-col: u32, end-line: u32, end-col: u32)` — see §3 fact 9 (a record param in an imported instance type is refused by wasmparser 0.26x unless the record is exported/named inside the instance type, which hand-written WAT cannot express cleanly).

## 3. wasmtime 50.0.4 API facts relied on (all read in `~/.cargo/registry/src/index.crates.io-1949cf8c6b5b557f/`)

1. `wasmtime::component::bindgen!({ world: "extension", path: "wit" })` emits, **at the invocation site**: `Extension` / `ExtensionPre` (world in UpperCamelCase), methods `call_activate`, `call_deactivate`, `call_call`, `call_on_event` (`wasmtime-internal-wit-bindgen-50.0.4/src/lib.rs:3150-3230`: `pub fn call_{name}<S: AsContextMut>(&self, store: S, …)`), and a module path `<namespace>::<package>::<interface>` = `scode::host::host` holding the `Host` trait, the types (`EditorRange` before the shape change) and `add_to_linker::<T, D>(linker, host_getter: fn(&mut T) -> D::Data<'_>)` with `D: HasData` (lib.rs:1623-1635). Used as `add_to_linker::<StoreData, HasSelf<StoreData>>(&mut linker, |data| data)` (`has_data.rs:301`).
2. `Store::limiter(&mut self, limiter: impl (FnMut(&mut T) -> &mut dyn ResourceLimiter) + Send + Sync + 'static)` (`src/runtime/store.rs:953`); `ResourceLimiter::memory_growing(&mut self, current: usize, desired: usize, maximum: Option<usize>) -> wasmtime::Result<bool>` (`src/runtime/limits.rs:69`) — **`desired` is in bytes** (observed: a page-multiplied cap refused a 1-page memory with "memory minimum size of 1 pages exceeds memory limits").
3. `Config::consume_fuel`, `Config::epoch_interruption`, `Config::wasm_component_model`, `Config::cranelift_opt_level` exist without extra features (`src/config.rs:643, 788, 1296, 1592`); `Config::wasm_threads` and `Config::parallel_compilation` need the `threads` / `parallel-compilation` features (absent from the feature list used here, so neither is called).
4. `Store::set_fuel(u64)` / `get_fuel` / `set_epoch_deadline(ticks_beyond_current: u64)` / `epoch_deadline_trap()` (`store.rs:1039, 1012, 1107, 1138`); `Engine::increment_epoch()` (`src/engine.rs:928`). There is **no epoch ticker in wasmtime**: the embedder bumps the epoch.
5. Traps: `wasmtime::Trap::{OutOfFuel, Interrupt, MemoryOutOfBounds, UnreachableCodeReached, …}` (`wasmtime-environ-50.0.4/src/trap_encoding.rs`); the epoch deadline surfaces as `Trap::Interrupt` (`src/runtime/vm/libcalls.rs:817`); classification via `Error::downcast_ref::<Trap>()`.
6. `Component::new(&engine, bytes)`, `Component::component_type().imports(&engine) -> impl Iterator<Item = (&str, ComponentExtern)>` (`src/runtime/component/types.rs:1091`), `Linker::instantiate_pre`, `ExtensionPre::new(..)?.instantiate(&mut store)`. **`Component::deserialize` is `unsafe fn` in 50.0.4** — not used; `#![forbid(unsafe_code)]` stays. Consequence: no `precompile_component`/deserialize path in this crate (residual R7).
7. wasmtime-wasi p2: `add_to_linker_sync::<T: WasiView>(&mut Linker<T>)` (`wasmtime-wasi-50.0.4/src/p2/mod.rs:452`); `WasiView`/`WasiCtxView` live at the crate root (`src/view.rs:36`), `ResourceTable` is `wasmtime::component::ResourceTable`; `WasiCtxBuilder::new().build()` is the empty context (no `preopened_dir`, `env`, `args`). wasmtime-wasi 50.0.4 carries a **non-optional `tokio` dependency** (`Cargo.toml:104`, features `rt, time, sync, io-std, io-util, rt-multi-thread, net`): tokio is in `Cargo.lock` transitively under the `wasm` feature only; this crate never names it.
8. `wat = 1.261.0` (pinned to wasmtime's own `wat` dependency) parses the component text; the strict component-index syntax is required: `(alias core export $i "memory" (core memory $mem))`, `(memory $mem)`, `(realloc $realloc)`; `(memory $i "name")` is rejected. A component whose core module needs `realloc` for `canon lower` needs an **already instantiated** core instance exporting memory + realloc, so every fixture is two core modules (`$mem_mod` instantiated first, `$m` importing its memory).
9. Canonical ABI as validated by wasmtime 50 for these signatures (observed through `Component::new` type errors): a **lifted export** with indirect results (`call(op, json) -> result<string, string>`, `activate() -> result<_, string>`) is a core func `(param …) (result i32)` whose single `i32` is the pointer to the result area; a **lowered import** with indirect results (`editor-read`) is a core func `(param … i32)` whose last `i32` is the return pointer the caller owns. `result<string, string>` in memory is `[disc: u8][ptr: u32 @4][len: u32 @8]`. Instantiating a module with a data segment runs guest code (consumes fuel; needs `set_fuel` before `instantiate`); a fresh `Store` trips the epoch deadline unless `set_epoch_deadline` is called first.
10. wasmparser 0.26x `validate_and_register_named_types` (`validator/component.rs:793`) refuses an imported instance type whose function takes a record parameter unless the record is itself a named export of that instance type ("instance not valid to be used as import") — the reason for adaptation 11.

## 4. Exact commands and counts

Env for every shell: `PATH=/home/thragg/.bun/bin:/home/thragg/.cargo/bin:…`, `TMPDIR=$HOME/cache/tmp`, `CARGO_PROFILE_DEV_DEBUG=0`, `CARGO_TARGET_DIR=$HOME/cache/ext-target`, `CARGO_BUILD_JOBS=2`, `bash ~/cache/scode-build-guard.sh` before each cargo invocation. wasmtime 50.0.4 + deps were built once in that target dir (the first `cargo check --features wasm` took 1 m 08 s wall; crates were already in the registry cache from an earlier agent, `wat`/`wit-parser`/`wit-component` were downloaded from crates.io).

| Command | Result |
|---|---|
| `cargo test -p scode-ext` | 36 unit + 4 props + 1 zero-idle = **41 passed, 0 failed** (no wasmtime compiled) |
| `cargo test -p scode-ext --features wasm` | 41 + 9 wasm_host = **50 passed, 0 failed** |
| `cargo test --workspace` (no feature) | **1 360 passed, 0 failed, 12 ignored** across 99 test binaries (includes the 41 above); wasmtime not built |
| `cargo clippy -p scode-ext --all-targets` and `--features wasm --all-targets` | 0 warnings (besides the pre-existing `unused_workspace_dependencies` notes on `scode-ext`/`scode-service`/`scode-vim`) |
| `cargo fmt -p scode-ext -- --check` | clean |
| `cargo bench -p scode-ext --features wasm --bench ext_bench` | see §5 (divan, 100 samples) |

Measured inside the wasm tests (debug profile, `--test-threads=1`, printed by the tests):

| Measurement | Value | Budget (PRD 070 §8 / §12) |
|---|---|---|
| fuel stops `loop { br }`: wall | < 2 s asserted; fault `fuel`, fuel_left 0, sticky until `re_enable` | — |
| epoch stops a guest looping on a host call that sleeps 20 ms then bumps the epoch 1 000 ticks | fault `epoch`; `editor_reads ≥ 1` | — |
| `editor-read` without the grant | backend never called (`reads == 0`), guest faults on its own | deny by default |
| memory cap (`memory.grow` loop) | fault `memory` (limiter refused + trap) | 64 MiB default |
| 10 instances + 5 activations | **2.2 ms**, `VmRSS` delta **0.02 MiB** (34 124 → 34 144 kB, `/proc/self/status`) | ≤ 100 ms, ≤ 64 MB |
| RPC round-trip, 200 calls, 66 B payload | **p50 6.6 µs, p95 15.0 µs** | ≤ 2 ms p95 |
| cold host (engine + wasi linker + wat compile + instantiate + activate, in-process) | **38 ms** (debug profile) / **2.2 ms** (release, bench median of 100 fresh engines) | ≤ 150 ms |

## 5. Bench numbers vs S8 (divan, release, `usr1`, 100 samples)

| Row | fastest | median | mean | vs S8 |
|---|---|---|---|---|
| `authorize_1_grant` | 39.7 ns | 39.7 ns | 180 ns | — |
| `manifest_parse_8k` (8.6 KiB manifest, 130 commands, parse + validate + serialize) | 81.1 µs | 88.0 µs | 97.4 µs | — |
| `receipt_log_append` (append + NDJSON of a 1 024-entry log) | 881 ns | 9.5 µs | 9.4 µs | — |
| `redact_event_document` | 152 ns | 195 ns | 238 ns | — |
| `wasm_activate` (instantiate + activate) | 30.9 µs | 33.4 µs | 37.3 µs | ≤ 500 ms ✓ |
| `wasm_cold_instantiate` (Host::new + WAT compile + instantiate) | 2.03 ms | 2.20 ms | 2.24 ms | ≤ 150 ms ✓ (in-process; excludes process start — WS6b) |
| `wasm_rpc_roundtrip` (`call("echo", 19 B)`) | 167 ns | 173 ns | 192 ns | ≤ 2 ms p95 ✓ |

Divan reports fastest/median/mean, not p50/p95; the p50/p95 figures for RPC are from the 200-call test above (p50 6.6 µs, p95 15.0 µs, debug profile). The bench medians are lower than the test's p50 because divan's loop keeps the store hot; both are far under 2 ms.

## 6. What `services/scode-ext-host` (WS6b) must add

- The **binary**: one process per workspace window (ADR-0005 "host process"), speaking `scode-ipc/v1` (the framer in `crates/scode-service`) over a Unix socket; request ids, cancellation (`gen`), backpressure.
- **Dispatch**: map `scode-ipc/v1` ops to `Host`/`Instance` (`activate`, `call`, `on-event`, `deactivate`, receipts, `.scx` install); one `runner::Cap` per process; `runner::Runner` over an `Instance`-backed `Backend` for latest-wins and the poll-driven watchdog.
- **The epoch ticker**: the only thread WS6b may add — bump `Host::bump_epoch(1)` every `EPOCH_TICK_MS` **while a call is in flight**, sleep otherwise (0 wakeups at idle). `Instant::now`/`SystemTime::now` live there too (this crate takes `now_ms`/`granted_at_ms` as arguments).
- **`.scx` loading over fd 0**: `Package::from_scx(std::io::stdin())`-style streaming (no path authority), signature verification with real roots (replacing `Ed25519Verifier`'s stub), consent receipts written via `ReceiptLog::append_ndjson` under the data dir.
- **FD-only sandbox** before parsing byte 0: reuse `scode-service`'s `PlatformSandbox` (Landlock + seccomp + `NO_NEW_PRIVS`), empty or read-only font/fontconfig dirs as needed; never `RLIMIT_AS`.
- **"Exits when 0 active"**: the reaper rule from `scode-service` — count active instances, exit on 0 (C4 "0 B RAM, 0 processes when none enabled"); the ticker thread must not keep the process alive.
- Decide the **precompiled-artifact** path: `Component::deserialize` is `unsafe` in wasmtime 50.0.4, so either compile `extension.wasm` bytes at activation with `Host::compile_bytes` (safe, ~2 ms per component here) or add an audited `unsafe` shim in a separate crate (ADR-0005 "compile at install, activate by deserializing" needs an owner decision).
- Real Ed25519 roots/revocations, SHA-256 fingerprints for receipts, the zstd/tar `.scx` reader if PRD §7 is kept (residuals R4/R5).

## 7. Residuals

- R1 Manifest keys: brief (`name`, `contributions`) vs PRD 070 §5 (`id`, `contributes`, `activation`, `entry`). `activation` events are not modelled; the validator rejects them. Needs an owner decision; one-line change either way.
- R2 Manifest size cap 256 KiB (brief) vs 64 KB (PRD §5).
- R3 MCP progress notifications, `roots/list`, `notifications/initialized` handling, and `_meta` beyond `Call::meta` are not carried (not needed for the IDE's own tools).
- R4 No cryptographic package fingerprint in receipts (no hash crate); VeloFiles binds to a SHA-256 inventory.
- R5 `.scx` is a flat v1 container, not the PRD's zstd tar.
- R6 No `E_TIMEOUT` in `scode-proto`: timeouts are `E_CANCELLED`.
- R7 `Component::deserialize` is `unsafe` in wasmtime 50.0.4 → no precompiled artifacts without an audited shim.
- R8 The 21-code deviation (adaptation 1) and the implications table (adaptation 2) are proposals.
- R9 The `empty_wasi` policy flag exists and the linker is populated from an empty `WasiCtx`, but no fixture exercises a real `wasi:cli/*` import end to end (the `wasi_import.wat` fixture only proves the import-name policy; a rustc `wasm32-wasip2` guest would be the real test — needs a `wasm32-wasip2` target on `usr1`).
- R10 The gated `editor-read` fixture ends in a `protocol` trap (the host refuses without calling the backend; the guest loops until it corrupts its own return area) — correct deny-by-default behaviour, but the fault reason is not `denied`; WS6b's runner should surface the refusal as such.
- R11 The `wasm` feature pulls `wasmtime-wasi`'s non-optional `tokio` into `Cargo.lock` (transitive, feature-gated); `cargo-deny`'s "one tokio" rule is satisfied (same 1.x as `scode-lsp`).
