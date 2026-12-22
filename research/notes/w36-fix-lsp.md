# W36 fix — scode-lsp (W35 rows R1-R4)

| | |
|---|---|
| Status | complete (4/4 rows shipped, 0 reverted) |
| Owner | w36-fix-lsp agent for orchestrator (t5g) |
| Last updated | 2026-12-15 |
| Depends on | research/notes/w35-review-lsp-doc.md (+ probe), research/notes/w34-fix-lsp.md |
| Branch | opt/w36-fix-lsp (worktree scode-wt-w36-fix-lsp) |

Method: R1-R3 red-first on pre-fix HEAD c1f4b5d, R4 red reproduced on HEAD release; reviewer probe (canonical/rename/renameclient/renameconflict) run before and after against this worktree. All numbers --release unless noted; 1-min loads 0.7-5.1 during runs.

## Findings

| row | fix (file:line) | test (file:line) | red assertion quoted (pre-fix) | before -> after (with load) | guards run |
|---|---|---|---|---|---|
| R1 | client.rs:2258 validate_rename_uri before notifying; client.rs:2284 rename_uri `?` propagated before uri_map repoint (fn client.rs:2238) | w30_regressions.rs:933 | `W36 R1 regression: did_rename_files reported success renaming A onto held uri B: true` | probe before (load 0.8): Ok(true), B flush Ok(1) with no wire didChange, A edit2 Ok(0) no wire, didRenameFiles on record -> after (load 2.4): Err(E_CONFLICT `uri file:///cb.rs already open as doc:9702`), no didRenameFiles record, B v2 and A v3 both on wire, flushes Ok(1)/Ok(1) | w15 rename sync unit, mock integration (33), scode-app rename suites (62) in workspace |
| R2 | sync.rs:46 canonical_document_uri; sync.rs:254 did_open stores canonical in DocState/uri_index/DidOpenOut; client.rs:1062 uri_map keyed by opened.uri | w30_regressions.rs:770, :809 | `assertion left == right failed: W36 R2 regression: did_open returned verbatim uri "file:///my file.rs" instead of canonical "file:///my%20file.rs"  left: "file:///my file.rs"  right: "file:///my%20file.rs"` | probe before: didOpen `file:///my file.rs` vs didChange `file:///my%20file.rs` (also /a/../b.rs, FILE://) -> after: didOpen/didChange/didClose all canonical for all 3 cases | W10 concurrent fuzz, text-oracle fuzz, mock integration, w34 untitled test |
| R3 | sync.rs:641 validate_rename_uri + sync.rs:669 rename_uri canonicalize and Err E_LSP/detail before mutating; client.rs:2239 parse/canonicalize new_uri before notifying | w30_regressions.rs:868, :1025 | `W36 R3 regression: rename_uri accepted an invalid new uri: ()`; `W36 R3 regression: did_rename_files accepted an invalid new uri: true` | probe before: rename=Ok(()) uri_of=`not a uri`, client Ok(true) + wire didChange uri=`not a uri` -> after: Err(E_LSP `invalid document uri not a uri: relative URL without a base`, detail = parse error), uri unchanged, no didRenameFiles record, flush Ok(1) on original uri; space rename stores `%20` form, non-canonical alias of held uri is E_CONFLICT | same as R1/R2 |
| R4 | tests only: w30_regressions.rs:373 o7 ratio assertion dropped, 250us ceiling kept | w30_regressions.rs:373 | `O7 regression: fast/checked ratio 0.94 (fast 73.009µs, checked 68.56µs, bound >= 1.05 in-process; hot-buffer reproduced gain ~1.1x alternating, pre-fix fast was the checked resize chain)` (also 1.03 FAILED; 2/6 pre-fix runs failed, load 1.3-2.2) | pre-fix ratios 1.14, 1.03F, 1.12, 1.16, 0.94F, 1.09 -> after: 5/5 release runs green, ratios 1.11/1.12/1.07/1.12/1.08, fast 70-76us vs 250us ceiling (load 4.3) | full release w30 suite 19/19 (o6 ratio kept, measured 1.65x) |

## Harness before/after

No scode-bench scenario covers the rename/canonical paths (same as W34); the reviewer probe before/after above is the measurement. No-regression guard, --release -p scode-bench lsp_client_overhead, 2 runs after (load 3.9): p50 0.0006/0.0005ms, allocs/op 12, bytes/op 2452 (W34 before 0.0005/0.0006ms, 12 allocs/op). No gain claimed for correctness rows.

## Fuzz + verify

- Text-oracle fuzz: `c1_multi_edit_text_oracle` PROPTEST_CASES=6000000 --release: 72.77s, 0 failures.
- W10 concurrent fuzz (scratch $HOME/cache/w36-fuzz = w30-fuzz repointed, 70s): sequential 23s 276,176 episodes / 2,900,316 deltas 0 divergences; concurrent writer+2 flushers 47s 235,920 writer deltas, 0 range-fails, final server == truth.
- Crate debug `cargo test -p scode-lsp --all-targets`: 118 passed + 1 ignored (62 unit + 3 frame_caps + 33 integration/mock + 19 w30_regressions + 1 w31b_x11); pre-fix baseline measured 113 + 1 ignored. Release w30_regressions 19/19.
- Ignored real-server (--release --all-targets -- --ignored): 1 passed (rust-analyzer, 4.05s, load 5.05).
- `cargo clippy --workspace --all-targets -- -D warnings` exit 0; `cargo fmt --all -- --check` clean.
- Workspace debug `cargo test --workspace --no-fail-fast`: 734 passed / 0 failed / 5 ignored = HEAD total 729 + 5 new w36 tests (diff adds 5 tests, removes none; crate HEAD baseline 113 measured pre-fix).

## For the owner

1. docs/prd/060-lsp.md section 9, amend the W34 same-string claim to: "Document URIs are canonicalized at open and rename (parsed Url serialized form stored): didOpen, didChange and didClose carry the identical canonical string; an unparseable URI fails open/rename with E_LSP (invalid document uri <uri>: <parse error>, detail = parse error) and mutates nothing."
2. docs/prd/060-lsp.md section 9, add: "did_rename_files validates the target before notifying: an unparseable target is E_LSP and a target held by another open doc is E_CONFLICT, returned before any workspace/didRenameFiles notification; sync mirror and uri_map repoint only after a successful rename when a server was notified, so a refused rename leaves both documents syncing on their original URIs."
3. docs/prd/060-lsp.md section 9, replace the o7 ratio budget with: "650KB frame read on a reused stream <= 250µs average (--release; HEAD ~70µs); no fast/checked ratio assertion for o7 (pre-fix distributions overlap, observed 0.94-1.16x). The o6 >= 1.5x ratio budget is unchanged."

## Disagreements, with evidence

- R4 brief says keep o7's "allocation assertion"; o7 has no allocation assertion (file:373 measures time only). The deterministic assertion retained is the 250µs ceiling; only the ratio assertion was dropped.
- R1 validates before notifying (W35 proposed fix), stricter than the brief's one-line summary: a refused rename sends no didRenameFiles (probe after: record absent; HEAD record present). A post-notify rename_uri Err (concurrent open racing the target) still propagates with uri_map untouched.
- did_rename_files with an unparseable new_uri now Errs before notifying even when old_uri is not open (previously Ok(sent)); with a held target and an open doc it Errs even when no server would be notified (previously Ok(false)). App callers unwrap_or(false) and fall back as before; workspace app suites green.
- Two documents whose URIs canonicalize to the same string now collide in the sync uri_index; pre-fix they held distinct verbatim keys but identical wire URIs after typed didChange serialization (already desynced). No duplicate-URI rejection was added (outside the four rows).
- HEAD workspace total 729 is derived (final 734 minus the 5 added tests), not a separate pre-fix workspace run; the pre-fix crate baseline (113 passed) was measured directly.
