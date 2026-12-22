# w29-uiready probe

Probe for `research/notes/w29-uiready.md` (UI-readiness contract audit). Two modes,
one binary:

- `dto` — JSON round-trips every `Serialize` public DTO of `scode-proto` (26 types:
  ids, offsets, ranges, `EolKind`, `TextEdit`/`ByteEdit`/`EditList`, `ChangeOrigin`,
  `DocDelta`, `ErrorCode`, `ScodeError`, the three configs and their patches), prints
  the exact wire JSON per type, and runs the u64 → JS-number precision check
  (2^53, 2^53+1, u64::MAX). Deterministic; `DTO_ROUND_TRIP_ALL_OK=true` is the pass line.
- `sync` — times every sync-candidate `scode-app` call on a 10k-line / 537 KB Rust
  document (untrusted project, no LSP spawn) and on the 050 §8 budget fixture
  (1 024 lines): p50/min/p95 over 3 warm-ups + 30 iterations, `black_box` on inputs
  and outputs, allocs/op and bytes/op from the counting allocator; in-process oracles
  (memcpy of the document bytes, memchr) in the same run; load average before/after.
  Two attribution rows isolate the `document_edited` cost: the same text as a plain
  `.txt` (no syntax document) and the O(n) `utf16_to_byte_in_str` scan alone.
- `seq`, `debug` — small scaffolding used while writing the probe (the
  `apply_edits` → `find_in_document` sequence and three regex-escape checks); kept
  because they document two assumptions the `sync` rows rely on.

`src/alloc_tracker.rs` is a verbatim copy of `crates/scode-bench/src/alloc_tracker.rs`
(`CountingAllocator` as `#[global_allocator]`, `AllocSnapshot`, `AllocDelta`) as the
common rules prescribe; it is the only file here containing `unsafe`.

`contract/` holds the three appendices the note links (not built, not run):
`CAPABILITY-MATRIX.md` (57 PRD lines, one row each), `DTO-AUDIT.md` (every public
type → JS shape → verdict, nsh rules R1–R11 with file:line), `LIFECYCLE-ERRORS.md`.

Build and run (fixtures and logs go under `$HOME/cache/w29-uiready/`, never `/tmp`;
`TMPDIR` and the shared target dir per the common rules):

    export PATH="$HOME/.cargo/bin:$HOME/.local/bin:$HOME/.bun/bin:$PATH"; export TMPDIR=$HOME/cache/tmp; export CARGO_TARGET_DIR=$HOME/cache/perf-shared; export CARGO_BUILD_JOBS=4
    cargo build --release --offline --manifest-path research/probes/w29-uiready/Cargo.toml
    $CARGO_TARGET_DIR/release/w29-uiready-probe dto      # §2 wire shapes + precision table (note §2)
    $CARGO_TARGET_DIR/release/w29-uiready-probe sync      # §1 hot-path map: every number in the note's "Hot-path map" line

The numbers quoted in the note are from `sync-run2.log` (1-min load 5.4–5.7, sibling
`rustc` running: p95 untrusted, p50/min cited); `sync-run1.log` (load 6.8–7.4)
reproduces every p50 within ~20 % except the whole-document highlight rows, which
are not quoted. Build log: `$HOME/cache/w29-uiready/build.log` (1 min 26 s, release,
offline, `perf-shared`).
