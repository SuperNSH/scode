# W53 — closing re-audits (app after W51+W52; coords after W50)

Two independent read-only reviewers, same rules as every W33–W49 audit. You are the reviewer named by your ID.

| | |
|---|---|
| Status | active |
| Owner | orchestrator (terminal t5g) |
| Last updated | 2026-12-16 |
| Depends on | `research/notes/ROOT-CORE-SUMMARY.md` §12, the notes named in your scope, `AGENTS.md`, `docs/project-structure.md`, `~/.agents/skills/rust-fast-path-equivalence/SKILL.md` |

## `w53-review-app` — scode-app after W51 (`8b78a59`) and W52 (`6b2d007`)
Read: `research/notes/w48-review-app.md` (+ `research/probes/w48-review-app/`), `research/notes/w51-fix-app.md`,
`research/notes/w52-fix-pairing.md`, `research/notes/w43-shared-doc-app.md`, `docs/adr/0013-shared-editor-document.md`,
`specs/tla/SaveWatch.tla`.
1. **Closure.** Re-run every W48 probe against HEAD `77cc4bc`; a finding is VERIFIED only if the probe passes and its
   regression test is red on `8b78a59^1`.
2. **Attack W52.** The reconcile-side late content-hash pairing must never pair a doc edited since its last disk
   hash, must not mis-pair two identical files in the scanned directory, must be bounded on a 100k-entry directory,
   must not resurrect a doc the user deleted through the API (`delete_file`) vs. an external rename, must not pair
   across projects, and the inotify overflow path must surface `RescanNeeded` exactly once per overflow. Prove with
   the deterministic `process_fs_event` seam and a real-watcher case.
3. **Attack W51.** Resync aborts without `mark_saved` under a scripted failing sink while the editor keeps typing;
   shared-open converts a headless doc in place only when snapshot == mirror text, else `E_CONFLICT` and nothing
   mutated; CRLF survives shared resync/reopen/new-file open; detached RO docs reconcile after watcher install;
   `.git/info/exclude` < `.gitignore` < `.ignore` precedence in both builders; `rename` stops on a not-renameable
   prepare with no frame sent.
4. **Anything missed** across the shared path (drain order, exactly-once, revision gaps, concurrent `poll_events`
   vs an editing thread under the conformance suite, session restore of shared docs, RO + shared interplay).

## `w53b-review-coords` — lazy `DocCoords` after W50 (`be44985`)
Read: `research/notes/w49-review-coords.md` (+ probes), `research/notes/w50-fix-coords.md`, `research/notes/w47-lazy-coords.md`,
`crates/scode-doc/src/coords.rs`, `crates/scode-lsp/src/sync.rs`.
1. **Closure.** Re-run the W49 probes against HEAD; VERIFIED only if the probe passes and the test is red on `be44985^1`.
2. **Attack the copy-on-write.** Retain `Arc<DocCoords>` holders across several narrow edits and interleave
   server→doc conversions on another thread: every holder must convert against its own rope. Check the epoch
   retag of unshared survivors, eviction/pruning bounds under shrink→grow cycles (no unbounded growth, no wrong
   hits), cache behaviour on CRLF/CR-only/emoji at line edges, undo batches, and the clone frequency on the LSP
   path when shared (cost, not correctness).
3. **Guards.** Re-run the coords differential (12 722 cases) + proptest, the LSP text-oracle fuzz (≥ 120 s), the
   W10 concurrent fuzz, `cargo test -p scode-doc -p scode-lsp --all-targets` (+ `--ignored`); re-measure
   `cargo run --release -p scode-bench -- --scenario typing_replay_shared` (must stay ≤ 70 ms CPU/1000 edits
   at 10 MiB/64 B; report the row set).

## Method, verdict, report (both)
Red-proof on the merge's first parent via a scratch worktree (`git worktree add $HOME/cache/<ID>-base <sha>`,
removed before finishing). Read-only on `crates/**`, `docs/**`, `specs/**`; write only `research/notes/<ID>.md`
and `research/probes/<ID>/**`. `export PATH="$HOME/.cargo/bin:$HOME/.local/bin:$HOME/.bun/bin:$PATH"; export
TMPDIR=$HOME/cache/tmp; export CARGO_TARGET_DIR=$HOME/cache/<ID>-target; export CARGO_BUILD_JOBS=3`; build
only when ≥ 3 GiB are available; never two cargo builds at once; never `/tmp`; no subagents. Whole-workspace guard
once: `cargo test --workspace --no-fail-fast` (expect 859 passed / 0 failed / 6 ignored at `77cc4bc`), clippy
`-D warnings`, fmt. Report ≤ 80 lines: header table; verdict line **PASS** or **CHANGES NEEDED (c/h/m/l)**;
findings table (id, severity, file:line, what, reproducer + observed output, invariant, proposed fix); closure
results; guard results. Finish with exactly `hc send t5g '<ID>: DONE <PASS|CHANGES NEEDED> <c/h/m/l>'` — then stop.
