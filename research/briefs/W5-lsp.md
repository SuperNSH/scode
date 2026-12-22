# Brief W5-lsp — `crates/scode-lsp`

Worktree: `/home/thragg/nsh/scode-wt-w5-lsp` (branch `opt/w5-lsp`).
Scope: `crates/scode-lsp/**` only (+ report `research/notes/W5-lsp.md`).

## Environment (headless VM "usr1")
- `export PATH="$HOME/.cargo/bin:$HOME/.local/bin:$PATH"` in every shell (cargo, hc and `rust-analyzer` live there).
- **Private target dir, never `/tmp`** (small tmpfs): `export CARGO_TARGET_DIR=$HOME/cache/w5-lsp-target` for every cargo command. Fixture crates for the real-server test go under `$HOME/cache/w5-lsp-fixture`.
- `references/` clones live ONLY in the main checkout at `/home/thragg/nsh/scode/references/<name>` (gitignored, absent in your worktree). **Authoritative async-lsp API**: `~/.cargo/registry/src/*/async-lsp-0.2.4/src/` (fetch by adding the dep).

## Hard rules (AGENTS.md + docs/project-structure.md §3)
- Scope: ONLY `crates/scode-lsp/**` plus your report. Never touch root `Cargo.toml`, other crates, `docs/`, `specs/`, `references/`, or git state other than the one commit named below.
- Dependencies: `scode-proto`, `scode-doc` (read-only use of its coordinate APIs), `async-lsp`, `lsp-types`, `tokio`, `tracing`, `parking_lot`, `serde` via `workspace = true`. Dev: `proptest`, `divan`, `serde_json`, `tempfile`. Confirm via `https://crates.io/api/v1/crates/async-lsp/0.2.4` whether a default feature set exists; the ADR lists only `omni-trait` + `tracing` — if a `stdio`/`tokio` feature exists and is required for the client `MainLoop`, report it and enable exactly that (a feature is not a version change).
- Crate-level attribute `forbid(unsafe_code)` and `deny(missing_docs)` in `src/lib.rs`; document every public item. Public APIs return `scode_proto::ScodeResult<T>`; NO panic on public input or on any server-controlled input (frames, JSON, paths, numbers from the wire are untrusted: no `unwrap`/`expect`/`assert`/`panic!` outside `#[cfg(test)]`, checked arithmetic on every wire integer, bounds-checked slicing on every frame).
- Dependency direction: `cargo tree -p scode-lsp -e normal --prefix none | awk '{print $1}' | sort -u` must contain none of: nsh, tree-sitter, hyper/reqwest (any network crate). `serde_json::Value` never in the public API.
- **Positions**: reuse `scode_proto::{LineCol, TextEdit, DocDelta, Revision, RequestId}` and `scode_doc::coords` byte<->UTF-16<->line conversions — do NOT write a second position mapper (060 §3: "single source, property-tested").
- Performance: every budget needs a Divan bench (`crates/scode-lsp/benches/lsp_bench.rs`, `harness = false`) or an integration timing, a measured number, and a written fallback. Never invent a number.
- Verification (all must pass before reporting):
  ```sh
  cargo fmt -p scode-lsp && cargo fmt -p scode-lsp -- --check
  cargo test -p scode-lsp            # plus: cargo test -p scode-lsp -- --ignored real_server_*  (report the number)
  cargo clippy -p scode-lsp --all-targets -- -D warnings
  cargo bench -p scode-lsp --no-run
  cargo doc -p scode-lsp --no-deps -D warnings
  ```

## Skills to read first (absolute paths; also installed under ~/.config/opencode/skills/)
- /home/thragg/nsh/scode/references/hmziqrs-ai/languages/rust/rust-fast-architecture/SKILL.md (single-writer actors, bounded channels, Tokio tuning — cite for the runtime shape: ONE multithread runtime, 2 workers, blocking stdio reads on dedicated threads)
- /home/thragg/nsh/scode/references/hmziqrs-ai/languages/rust/rust-shared-work/SKILL.md (**per-key initialisation, ordered worker queues, cancellation, bounded pending results** — this is your router/sync design)
- /home/thragg/nsh/scode/references/hmziqrs-ai/languages/rust/rust-fast-path-equivalence/SKILL.md (stale-drop / cancel / cache-state equivalence proofs)
- /home/thragg/nsh/scode/references/hmziqrs-ai/languages/rust/rust-string-perf/SKILL.md (no String per request id; reused frame buffers)
- /home/thragg/nsh/scode/references/hmziqrs-ai/coding/test-quality-guardrails/SKILL.md

## Required reading
- `docs/prd/060-lsp.md` in full (§2 P0 list, §3 architecture + module list, §4 lifecycle/timeouts/backoff, §5 doc sync, §6 features, §7 workspace edits, §8 routing/recipes, §9 failure policy + budgets, §10 security/trust, §11 TLA + tests, §13 recipe JSON).
- `docs/adr/0004-lsp.md` (async-lsp =0.2.4 client `MainLoop`; `CappedLspReader` 64 MiB; bounded queue 512 + newest-wins; OUTGOING `$/cancelRequest` is ours; the G1–G3 gates + the 10k-request leak test decide framework vs in-house `MainLoop`+`ReqQueue` fallback).
- `specs/tla/LspSync.tla` + README traceability (`DidChange` -> `sync::did_change`, `Apply` -> `features::apply_response`, tests `sync_versions`, `stale_apply`). TLC green at MaxVer=3, 2 reqs (13,701/2,461 states, 2026-12-14).
- `docs/prd/110-security.md` (trust gates spawn; no shell; env minus secrets; paths canonicalised inside the workspace).
- `research/rust-runtime-audit.md` (async-lsp audit: unbounded channel + unchecked `Content-Length` risks; the fallback `MainLoop`/`ReqQueue` design).
- `docs/prd/040-editor-substrate.md` §5.3 (request ids, staleness).

## Contract (module names are normative)
- `positions.rs`: thin wrappers over `scode_doc::coords` to/from `lsp_types::Position`/`Range` (UTF-16 unless the server agrees to UTF-8 via `positionEncoding`; converted at the boundary only, per server).
- `transport.rs`: `CappedLspReader` (reject `Content-Length > 64 MiB` BEFORE reading the body -> `TransportError::OversizedFrame`, allocating nothing proportional to the claimed length); stdio wrapper around async-lsp's transport; outgoing `$/cancelRequest`; malformed frame -> reject + log + ignore; the 11th -> `StopServer`.
- `server.rs`: `ServerSupervisor` state machine exactly §4 (Stopped -> Starting -> Initializing -> Ready | Degraded | Failed(gave up)); spawn WITHOUT a shell (`tokio::process::Command`, argv only, env minus secret keys from settings, cwd = workspace root); `initialize` params per §4 (incl. `positionEncoding` preference UTF-8); capability/encoding/sync-kind cache; timeouts (init 10 s, request 10 s default with per-feature overrides, shutdown 2 s then kill); restart backoff 250 ms -> 500 -> 1 s -> 2 s -> 4 s, give up after 5; stderr ring buffer (100 lines), never logged verbatim by default.
- `sync.rs`: `DocumentSync` per doc: `did_open(uri, lang, text)` version 1; `did_change(&DocDelta)` -> incremental `TextDocumentContentChangeEvent`s in the server's encoding, applied in order; 75 ms debounce merging edits; **cap 200 changes then full text**; server `TextDocumentSyncKind::Full` -> always full text at most every 150 ms; files > 20 MB off by default (opt-in = full only, never > 100 MB); `did_close` drops pending requests for that doc; version strictly increases; `did_save`/`willSave` when registered. Invariants: ServerNotAhead; never a change for a closed doc.
- `router.rs`: `languageId -> ordered server ids` (recipes §8/§13; `Recipes` loaded from settings JSON, binary resolution in PATH with "not installed" status, no downloads); first server with the capability; per-server circuit breaker (degraded after 3 timeouts in 60 s); `request(kind, params) -> RequestHandle { id: RequestId, cancel() }` with newest-wins coalescing by (kind, doc, position); **bounded** queues (requests 512, notifications 512, diagnostics latest-per-doc/server).
- `features.rs`: typed wrappers for P0: diagnostics (publish -> version-filtered, merge per server, 150 ms debounce), completion, hover, definition, references, rename (prepare + apply plan), formatting, codeAction; `apply_response` enforces `responded_at == client_rev && !cancelled` (TLA `Apply`) else `Err(E_CANCELLED)`/stale; `plan_workspace_edit(WorkspaceEdit) -> ScodeResult<ApplyPlan>` validating every `TextDocumentEdit.version` against `scode-doc`/disk -> `E_CONFLICT` on any mismatch, text edits applied descending per file, create/rename/delete via a `FileOps` trait (UI boundary later; `MemoryFileOps` for tests).
- `client.rs`: `Client::start(config, trust, runtime) -> ScodeResult<Self>`; **untrusted -> zero spawns** (`Err(E_PERMISSION)`, status "LSP disabled (restricted mode)"); `shutdown()`; `status()` typed (`ServerStatus`, `ServerEvent`) — no UI types.
- Server-response paths are canonicalised; a definition outside the workspace root is rejected unless allow-listed (`E_PERMISSION`).

## Mock server (in-tree, no extra deps)
Use the "test binary as child process" pattern: `tests/common/mod.rs` spawns `std::env::current_exe()` with env `SCODE_MOCK_LSP=<script>` so that a dedicated `#[test] fn mock_server_entry()` (returns immediately when the env var is absent) runs the server loop — stdio LSP with scripted behaviours selected by the script name: diagnostics push after didOpen/didChange, completion with a configurable delay (cancel + stale drop), `textDocumentSyncKind::Full`, a malformed frame, an oversized frame (header claiming 70 MiB), a crash (exit mid-request), a slow consumer (never reads), `positionEncoding: utf-8`. It records its argv and env keys to a file so tests can prove "no shell" and "secrets stripped". Keep it <= ~300 lines.

## Budgets (060 §9) — Divan `crates/scode-lsp/benches/lsp_bench.rs` + integration timings
| metric | budget |
|---|---|
| client overhead per request (encode + enqueue + decode of a mock reply, excluding server time) | <= 5 ms p95 |
| diagnostics batch 5k -> typed `Vec<Diagnostic>` (not decorations) | <= 20 ms |
| position conversion batch 5k (reusing scode-doc; proves no second mapper) | <= 1 ms |
| server start (real `rust-analyzer`, installed at `~/.cargo/bin/rust-analyzer`) to first diagnostics on a tiny fixture crate — `#[ignore]` test; report the number and the RSS delta | <= 3 s |
| memory: client overhead | <= 10 MB |

## Correctness (060 §11 + ADR-0004 gates)
1. `LspSync` proptests named after actions: `sync_versions` (random Change/DidChange/Close; ServerNotAhead; never a change for a closed doc), `stale_apply` (random Request/Cancel/Respond/Apply; AppliedWasAnswered, NoApplyAfterCancel, ClosedHasNoInflight).
2. Mock-server integration: diagnostics round-trip typed and version-filtered (an older-version push is dropped); completion cancelled mid-flight is never applied; a superseded (stale rev) completion dropped; `Full` kind -> full text; > 200 changes -> full text; oversized frame rejected with no 70 MiB allocation (thread-local counting allocator in the test); malformed frame ignored, 11th -> server stopped; crash -> restart with backoff, diagnostics cleared, doc versions preserved; 5 crashes -> gave up.
3. **10k-request leak test**: 10k requests to the slow-consumer mock; bounded memory (counting allocator) and queue length never exceeds 512.
4. Untrusted workspace -> zero spawns (the mock server is never started; `Err(E_PERMISSION)`).
5. Paths from server responses canonicalised; out-of-root definition rejected unless allow-listed.
6. Workspace edit: version mismatch -> `E_CONFLICT`, nothing applied; descending application order per file.
7. No shell: child argv[0] == the configured command; env secrets listed in settings are absent (mock records env keys).
8. If any ADR-0004 gate cannot be met with async-lsp: implement the documented in-house `MainLoop` + `ReqQueue` fallback for that gate and say so in the report (framework vs fallback is an explicit decision you must justify with the measurement).

## Deliver
1. Report `research/notes/W5-lsp.md` (<= 70 lines): files, public API summary, framework-vs-fallback decision with the gate measurements, dependency-direction output, test counts, bench table (name, fixture, median/p95, budget, verdict), the real rust-analyzer number, honest misses with the written fallback, open questions, reviewer focus.
2. Commit on your worktree branch (DO NOT push): `git add crates research/notes/W5-lsp.md && git commit -m "feat(scode-lsp): <summary>"`.
3. Notify: `hc send t5g 'w5-lsp: DONE <one-line summary with the key budget numbers>'` (or `w5-lsp: BLOCKED <reason>`).
Do NOT start subagents.
