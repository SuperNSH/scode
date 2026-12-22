# W29 — `w29-bind` = `w29-bind`: nshm binding spike (prove the core is bindable, with the real toolchain)

Depends on: common rules; `references/nsh/website/docs/rust.md` (read in full, 758 lines — how
`#[native_module]`, `Registry`, `module::<T>()`, `class::<T>()`, `ModuleCx` Promises, `#[derive(JsObject)]`
DTOs and `.nsh/types/*.d.ts` generation work); `docs/project-structure.md` §5; `docs/prd/030-architecture.md`
(bridge rules: sync calls ≤ 1 ms, `catch_unwind` → `E_INTERNAL`, no `serde_json::Value`, no nsh types in
cores); `docs/prd/080-ui-nsh.md`; ADR-0002, ADR-0011; `crates/scode-app/src/**` (54 public fns),
`crates/scode-app/tests/app.rs` (the D1 script), `crates/scode-proto/src/**`.

`nsh` 0.9.0 is installed (`~/.local/bin/nsh`); the nsh sources are in `references/nsh` (read-only; build
output must go under `$HOME/cache/w29-bind-target`). Figure out from the docs how a native module is built and
type-checked (`nsh check` / `nsh build --target linux` / `nsh test`), whether `nsh-core`/`nsh-macros` come
from the installed toolchain or must be path deps on `references/nsh/crates/*`, and what toolchain they need.

Goal: a **minimal nshm crate `scode-native`** in `$HOME/cache/w29-bind/spike/` (own cargo project, empty
`[workspace]`, path deps on the core crates) that wraps a representative subset of `scode-app` with **no
logic**: `open_project` (async, `ModuleCx` Promise), `documents`/`quick_open`/`search_workspace` (async),
`open_document`/`apply_edits`/`highlight`/`folds`/`bracket_at`/`find_in_document`/`replace_in_document`
(sync), `poll_events` (sync), `save_document`/`close_project` (async). Then:
1. Generate `.nsh/types/scode-native.d.ts` and record every type that failed to map (`JsObject` limits) with
   the exact error.
2. Run a **headless TSX smoke test through nsh** (`nsh test` or whatever the docs offer) that executes the
   D1 sequence over the bridge: open project → documents → open document → apply_edits → highlight →
   find/replace → save → poll_events → close. LSP may be unavailable headless; degrade gracefully and say so.
3. Measure the **bridge overhead**: a no-arg sync call TSX→Rust→TSX (p50/p95 over ≥1000 calls) and an async
   Promise round trip; compare with the ≤ 1 ms budget. Measure the real sync calls (`apply_edits` on a
   10k-line doc, `highlight`) through the bridge.
4. **Classify all 54 public fns** of `scode-app`: sync-safe (measured < 1 ms worst case on a 10k-line doc /
   100k-file project) vs must-be-async (I/O, LSP, search, walks). Cite file:line and the measured latency.
5. **DTO audit**: every public type in `scode-app/src/types.rs` and `scode-proto/src/*` → JS mapping
   (u64 → f64 precision, enums with data, `PathBuf`, `Duration`, `char`, byte vs UTF-16 offsets per
   ADR-0002). List every type that would not cross a JS boundary losslessly and the exact change needed
   (report only — do not edit the core).

Fallback if `nsh-core` cannot build on this box (system libs, toolchain): capture the exact error, then
(1) still produce items 4–5 from the sources and the `.d.ts` mapping rules in the docs, and (2) build a
**pure-Rust binding conformance probe**: a JSON round-trip of every public DTO (serialize → deserialize →
assert equal; list failures) plus a run of the D1 sequence through a serialized request/response layer
(`serde_json` encoded requests → `scode-app` → encoded responses/events), which is the shape the bridge has.
Copy the spike source (no `target/`, no `.nsh/` build output) to `research/probes/w29-bind/` with a README.
