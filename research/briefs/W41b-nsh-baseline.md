# W41b — `w41b-nsh-baseline`: upstream baseline measurements for ADR-0013 (read-only on the fork's branch)

| | |
|---|---|
| Status | active |
| Owner | orchestrator (t5g) |
| Last updated | 2026-12-16 |
| Depends on | `docs/adr/0013-shared-editor-document.md`, `research/supercode-optimizations-brief.md` (§4, §5, measurement plan, fixtures), `references/nsh/docs/dev/editor.md` |

Measure the **unmodified** upstream editor (`d972f1e`) so the W41 spike has a baseline it does not have to
produce itself, on the items the spike will not touch:

1. **Position-dependent edits (brief §4).** `DisplayMap::edited` (`crates/nsh-base/src/editor/display.rs:575`)
   at the brief's fixtures (10 MiB / 64 B = 163 840 rows; 10 MiB / 1024 B; a 10 MiB single line): insert at
   first, middle and last row; same-length replacement; newline insertion; then same bytes, changed line
   count. Report µs per edit and how many row records moved, unwrapped uniform height first, then with
   wrapping and folds on.
2. **Layout-only text rebuilds (brief §1).** Change wrap width / font / tab size on a large document without
   editing: count `ed.text()`/`Buffer::text()` flatten calls and bytes (instrument with a counting allocator
   and a thread-local counter around `to_string`), and the accessibility `document_text` rebuilds.
3. **Resident memory (brief §5).** One document in 1, 2 and 4 splits; 1, 10, 50 and 100 tabs of 1 MiB;
   reclamation 5 s and 60 s after close; time to reopen. Report RSS and (Linux) PSS, live heap estimate.
4. **The ignored benches**: `cargo test --release -p nsh-base --lib bench_large_text -- --ignored --nocapture`
   and `bench_highlight_200k` — confirm they ran; record their numbers.

Setup: `git -C /home/thragg/cache/nsh-fork worktree add $HOME/cache/w41b-base d972f1e` (your checkout; never
touch `/home/thragg/cache/nsh-fork`'s main worktree or branch). Build with
`CARGO_TARGET_DIR=$HOME/cache/nsh-fork-target` (shared with the spike — the cargo lock serializes you; wait,
never build twice), `TMPDIR=$HOME/cache/tmp`, `CARGO_BUILD_JOBS=4`, `--release` for every number, `uptime`
before/after, p95 untrusted above load 3. Fixture generation (brief's script) outside the timed region.
Instrumentation goes in your worktree as test-only code; export it as a patch to
`/home/thragg/nsh/scode/research/probes/w41b-nsh-baseline/` with a README (one command per number).

Report: `/home/thragg/nsh/scode/research/notes/w41b-nsh-baseline.md` (≤ 80 lines): header table; per item a
table (configuration → p50/p95 → count/bytes → method); "highest remaining cost and who owns it"; "For the
owner". Never invent a number; label what could not be measured and why. No subagents. Never `/tmp`.
Finish with exactly `hc send t5g 'w41b-nsh-baseline: DONE <n_items_measured>/4 <headline>'` — then stop.
