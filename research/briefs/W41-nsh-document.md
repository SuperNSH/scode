# W41 — `w41-nsh-document`: the `EditorDocument` spike in a pinned nsh fork (ADR-0013)

| | |
|---|---|
| Status | active |
| Owner | orchestrator (terminal t5g) |
| Last updated | 2026-12-16 |
| Depends on | `docs/adr/0013-shared-editor-document.md` (the decision), `research/supercode-optimizations-brief.md` (§1–§3, measurement plan, fixtures), `references/nsh/docs/dev/editor.md`, `references/nsh/docs/dev/architecture.md` |

## Goal
Prove ADR-0013 in the nsh fork at `/home/thragg/cache/nsh-fork` (branch `scode/shared-document`, at upstream
`d972f1e`; this checkout is YOURS to modify — the scode repo is read-only for you except the two paths below).
Owner's rule: **least CPU per keystroke**; RAM is secondary. Deliver, in this order, each as its own commit
with its own tests so it can go upstream piecemeal:

1. **Mutation-site `EditBatch` publication (nsh-base).** Every accepted edit — typing, paste, IME commit,
   `EditorRef::edit`, undo/redo — emits `EditBatch { document_id, base_revision, new_revision, changes:
   [{ start_byte, end_byte_exclusive, inserted_utf8 }] }` to registered **native** consumers (a `Box<dyn
   Fn(&EditBatch) + Send>` registry on the controller/document; no JS, no flatten). Capture inserted bytes at
   the mutation site (the internal `Change` has `range` + `new_len`, `buffer.rs:32`). Apply order is the
   editor's own order; multi-cursor grouping and undo transactions are untouched.
2. **`EditorDocument` handle (nsh-base).** One per open file: the rope, a stable id, the revision, dirty /
   saved revision; views keep selection, scroll, folds, wrap, IME state. Two views over one document share
   undo (split pane). Keep every existing public API (`EditorRef::value()`, `onChange`, `value` prop) working.
3. **Step 1 of the brief.** One lazily materialized `Arc<str>` per *content* version, shared by `report_text`
   and the accessibility binding (`AccessibilityValue.text` takes `Arc<str>`); released on edit; `text_rev`
   bumps on wrap/font/tab-size changes must not rebuild text (separate content revision from layout revision).
   `onChange` keeps delivering `value` to existing clients, but no client ⇒ no string.
4. **Step 3 of the brief (only if 1–3 land with time left).** An immutable, revisioned snapshot type in
   nsh-core (UTF-16 length, range lookup, full-value fallback) passed through the mount boundary; the macOS
   `SinkText` keeps the full-string fallback. Otherwise write the exact design + the first patch sketch.

## Measurement (the brief's plan, before vs after, same box, same build settings)
- Fixtures: the brief's generator (128 KiB/64 B, 1 MiB/64 B, 10 MiB/64 B, 10 MiB/1024 B, 10 MiB single
  line) + 100 tabs; keep generation outside the timed region.
- Replay **through the controller**, not only `State`: insert/backspace pairs at first, middle and last row;
  a 1 MiB paste; newline insertion; same-length replacement; 1 000 cursors with one undo.
- Report per configuration: flatten calls and bytes per accepted revision, hash time, CPU time per 1 000
  edits (process CPU, `getrusage`), p50/p95 input→revision, RSS peak; with no consumer, with a selection
  listener only, with a whole-text listener, in controlled mode. `uptime` before/after; p95 untrusted above
  load 3. Baseline = upstream `d972f1e` (build it once from a scratch worktree: `git worktree add
  $HOME/cache/w41-base d972f1e` inside the fork).
- Run the existing ignored benches too (`cargo test --release -p nsh-base --lib bench_large_text --
  --ignored --nocapture`, `bench_highlight_200k`) and confirm they actually ran.

## Compatibility (tests, red-first where behaviour changes)
IME commit only accepted text; multi-cursor grouping + one undo; CRLF round trip; mixed Arabic/English and
grapheme boundaries; accessibility full-value fallback still served; two views one document; `onChange`
clients unchanged (value prop, controlled echo); Find/folds/diagnostics update after an `EditBatch`.

## Rules
- Build dir `CARGO_TARGET_DIR=$HOME/cache/nsh-fork-target`, `TMPDIR=$HOME/cache/tmp`, `CARGO_BUILD_JOBS=5`,
  `--release` for every number. Never `/tmp`. No subagents. Never two cargo builds at once.
- Rust skills: `~/.agents/skills/rust-fast-architecture`, `rust-fast-path-equivalence`, `rust-ownership-reuse`.
- You write in the scode repo ONLY `research/notes/w41-nsh-document.md` and `research/probes/w41-nsh/**`
  (export the branch as a patch series: `git format-patch d972f1e..scode/shared-document -o
  /home/thragg/nsh/scode/research/probes/w41-nsh/patches/`, plus the replay driver and fixtures script).
- No perf claims without numbers; label unavailable measurements; report the highest remaining cost and who
  owns it (nsh-base / nsh-core / platform / Supercode).

## Report — `research/notes/w41-nsh-document.md` (≤ 100 lines)
Header table; what landed per commit (file:line); before/after table per configuration with units, repeats,
load; compatibility test list with results; the `EditBatch` + `EditorDocument` API as implemented (signatures);
"For the owner" (fork hosting, upstream PR split); Not shipped. Finish with exactly
`hc send t5g 'w41-nsh-document: DONE <n_commits> <headline: CPU per 1000 edits before→after at 10 MiB/64B>'` — then stop.
