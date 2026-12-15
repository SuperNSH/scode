# W29 — `w29-perf-app` = `w29-perf-app`: scode-app — the per-keystroke pipeline and the event stream to the floor

Depends on: common rules; `crates/scode-app/src/**` (6.5k lines: `project.rs`, `features.rs`, `poll.rs`,
`search.rs`, `state.rs`, `types.rs`), tests; `docs/prd/030-architecture.md` (sync ≤ 1 ms), `docs/prd/040`,
`docs/prd/100-performance.md`, ADR-0002; `research/notes/ROOT-CORE-SUMMARY.md` §Editor-ownership invariant.

Measure the **whole keystroke pipeline end to end** on a 10k-line Rust document (real watcher, mock or real
rust-analyzer — say which): `apply_edits` → `document_edited` (shadow, incremental reparse + highlight, folds,
brackets) → LSP didChange (debounced) → diagnostics arrival → `poll_events`. Per stage: p50/p95, allocs, bytes.
Then: `poll_events` cost idle and with 1000 queued events; event coalescing (N keystrokes → how many events,
which carry revisions); the state maps (hasher: measure SipHash vs `rustc-hash`/`ahash` on the real access
pattern); `DocSnapshot`/`ShadowDoc` clone costs; `String` vs `Arc<str>` path churn per event; `find_in_document`
on 10 MB (prefilter? regex?), `replace_in_document` batching, quick-open filtering allocations per query,
`search_workspace` result marshalling, `undo_boundary`, session persistence cost (what is written per save).
Invariants: Editor-ownership (the app mirrors, never owns), staleness by `(DocHandle, Revision)`, trust
checked live at every LSP use site — name the guard for every proposal (the W14–W28 regression tests).
Targets: sync calls < 1 ms p99 through the bridge (the UI thread budget), per-keystroke app-side cost stated as
a number with its floor, zero polling.
