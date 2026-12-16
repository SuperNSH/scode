# W50 — `w50-fix-coords`: close the W49 findings on the lazy `DocCoords`

| | |
|---|---|
| Status | active |
| Owner | orchestrator (t5g) |
| Last updated | 2026-12-16 |
| Depends on | `research/notes/w49-review-coords.md` (+ `research/probes/w49-review-coords/`), `research/notes/w47-lazy-coords.md`, `crates/scode-doc/src/coords.rs`, `crates/scode-lsp/src/sync.rs`, `crates/scode-bench/src/scenarios.rs` (`typing_replay_shared`) |

## Goal
Close W49-H01/L01/L02 without giving up the W47 gain (10 MiB: 57 ms CPU/1000 edits).

| row | finding | fix | must keep / red-first |
|---|---|---|---|
| H01 | narrow edits (same epoch) rewrite shared cache entries and memo in place (`coords.rs:2644` apply_edit, `:2710` retain adjust, `:2742` memo, `:2757` Arc::clone; readers `sync.rs:796`, `client.rs:207`) — any older snapshot holder sees the new rope's coordinates | copy-on-write: when the structure is shared (`Arc::strong_count > 1` or an interior flag), a narrow edit clones the entries map/memo before rewriting; older snapshots stay immutable and correct; red-first with the reviewer's probe (a retained `Arc<DocCoords>` must convert against its own rope after a narrow edit on the lineage) | the UTF-16 edit contract (ADR-0002); LspSync text invariant; the W47 complexity test stays green (≤ 64 line computations per edit; the clone happens only when shared — document the cost) |
| L01 | cache growth bounded only by historic max line index; wide invalidations bump the epoch without pruning | prune entries ≥ current line count on wide invalidation and cap the map (e.g. ≤ 2× current line count, evict oldest epoch first); document the bound; test: shrink a doc from 100k lines to 10 → cache entries ≤ bound | memory bound documented |
| L02 | proof hygiene: W47's alloc test and `apply_edit` sequence tests do not compile on the parent; the differential passes trivially pre-fix | keep the adapted red forms the reviewer used (computations stubbed to the eager count on the parent) or make the tests compile on both (feature-detect the API with a cfg-free shim); the differential must compare lazy vs the eager oracle explicitly (not lazy vs itself pre-fix) | red on `1de2068^1` or labelled characterization |

## Rules
Worktree `/home/thragg/nsh/scode-wt-w50-fix-coords` on `opt/w50-fix-coords`. Scope: `crates/scode-doc/src/coords.rs`
(+ its tests), `crates/scode-lsp/src/sync.rs` (+ tests), `crates/scode-bench/**` (the complexity probe if needed),
`research/notes/w50-fix-coords.md`. `#![forbid(unsafe_code)]`, `#![deny(missing_docs)]`, `ScodeResult<T>`, no
panics on public input, no new dependencies, the UTF-16 edit contract (ADR-0002) byte-exact. Memory rule: before
every cargo invocation check `free -m` and wait (10 s steps, up to 10 min) until ≥ 3 GiB are available, then
`CARGO_BUILD_JOBS=3`; never two cargo builds at once; never `/tmp`; no subagents. `CARGO_TARGET_DIR=$HOME/cache/w50-fix-coords-target`,
`TMPDIR=$HOME/cache/tmp`. Re-verify: `cargo test -p scode-doc -p scode-lsp --all-targets` (+ `--ignored`), the
differential and LSP fuzz suites, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo fmt --all
-- --check`, `cargo test --workspace --no-fail-fast` (expect 836+ / 0 failed). Report `research/notes/w50-fix-coords.md`
(≤ 60 lines): per-row fix (file:line), red run quoted, differential/fuzz results, the W47 bench table re-run (must stay ≤ 70 ms at 10 MiB), "For the owner".
Commits `fix(scode-doc,scode-lsp): …` + `docs(notes): …`. Finish with exactly
`hc send t5g 'w50-fix-coords: DONE <n_items>/4 <headline: CPU/1000 edits at 10 MiB before→after>'` — then stop.
