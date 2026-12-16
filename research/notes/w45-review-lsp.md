# W45 — final re-audit of scode-lsp after W43 (W39-01..03 closure + W43 attack + full-crate verbatim sweep)

| | |
|---|---|
| Status | complete |
| Owner | w45-review-lsp agent for orchestrator (t5g) |
| Last updated | 2026-12-16 |
| Depends on | research/notes/w39-review-lsp.md, research/notes/w43-fix-lsp.md, research/notes/w38-fix-lsp.md, research/notes/w35-review-lsp-doc.md, research/notes/w36-fix-lsp.md, ROOT-CORE-SUMMARY.md §12, probes under research/probes/w39-review-lsp/ and research/probes/w45-review-lsp/ |

**Verdict: CHANGES NEEDED** — 0 critical / 0 high / 0 medium / 1 low. W39-01..03 verified closed in merge a3fbb4a; W35-01..04 re-verified. Audited HEAD 41d8597 (lsp crate byte-identical to a3fbb4a; intervening drift is docs + W42 bench only).

## Findings

| id | sev | crate | file:line | what | reproducer (observed) | invariant | proposed fix |
|---|---|---|---|---|---|---|---|
| W45-01 | LOW | scode-lsp | client.rs:2142 (decode), :2152 (DefaultBehavior arm) | prepare_rename (W32) cannot decode the LSP-spec bare-boolean result: Parse error propagates instead of Ok(None); the object form {"defaultBehavior":false} decodes but also collapses to Ok(None), so app falls back to a local word at a position the server declared not renameable | fake-server probe prepfalse (research/probes/w45-review-lsp/prepfalse-head.txt): mode=false/true (result:false/true) -> Err(Parse "data did not match any variant of untagged enum PrepareRenameResponse"); objfalse/objtrue -> Ok(None); range -> Ok(Some(...)); null -> Ok(None) | a spec-conformant prepareRename answer must not error the feature; defaultBehavior:false must not be indistinguishable from "no prepare support" (fallback) | pre-check bare bool before typed decode (true -> Ok(None) fallback-valid; false -> Err or distinct not-renameable signal, owner decision), and map DefaultBehavior{default_behavior:false} to that same signal instead of Ok(None) |

## Closure of W39-01..03 and W35-01..04 (probes re-run on HEAD; tests red on merge first parents)

- W39-01 VERIFIED: probe fileopsalias — version_of(space)=Ok(Some(1)), read_text(space)=mirrored text, write_text(space)=Err(Permission) with no disk file (attack-head.txt).
- W39-02 VERIFIED: probe diaggen/diaggen2 — generation(alias)=1 for space/FILE/dotdot/localhost, %2e boundary stays 0, unparseable verbatim (attack-head.txt).
- W39-03 VERIFIED: serial audit (serial-audit.txt) — all 3 thread-spawning w30 tests take serial() before first spawn; w38_r1 included; crate debug+release suites green incl. o1 (no recurrence).
- W35-01 VERIFIED: probe renameconflict — A->held-B Err(E_CONFLICT) pre-notify, A v3 and B v2 didChanges both on wire (w35-probes-rerun.txt). W35-02 VERIFIED: probe canonical — didOpen/didChange/didClose all carry canonical URIs (%20/dotdot/FILE). W35-03 VERIFIED: probes rename/renameclient — invalid rename Err(E_LSP) pre-mutation/pre-notify, uri unchanged, space rename stores %20. W35-04 closed by W38 paired-median o7 (green in release suite; W39 simulation stands).
- W37/W38 neighbourhood re-checked via probes collision (duplicate canonical open Err E_CONFLICT) and diaglookup (all alias entries hit) in w35-probes-rerun.txt.

## Invariants attacked (probes under research/probes/w45-review-lsp/)

- Verbatim-hit-first generation (server.rs:434): equivalent to canonicalize-first — the only insert site (publish_with_floor, server.rs:284) stores canonical-or-verbatim-unparseable keys, so a verbatim hit implies the query is already the canonical key. Probe diaggen2: solo-store generation==uri_generation for 11/11 spellings incl. a second distinct %2e entry and %2E (distinct form misses consistently in every entry point); genrace 4 publishers x250 via mixed aliases -> final generation 1001 exact, reader decreases 0 (the two-lock window can only observe a later publish/clear, never a stale alias value). o11 zero-alloc bound preserved (release suite green).
- Remaining verbatim-URI lookups swept (every uri_map/uri_index/entries/resolver site in src): sync doc_for_uri (internal, canonical change.uri only); client coords_for_uri (:196) and Coords/Version hooks (:893,:926) only ever receive lsp_types::Url-serialized strings (publishDiagnostics params.uri.as_str(), WorkspaceEdit Url keys, Location uris), for which verbatim==canonical; did_rename_files verbatim-then-canonical old-key is safe under flush_lock (all uri_map mutators take it); MemoryFileOps is a self-consistent in-memory double. No remaining alias-miss lookup found.
- ClientFileOps create/rename/delete (attacked, not filed): no uri_map lookup exists there; PathPolicy Url-parses, so space/dotdot/localhost behave identically to canonical (probe fileopsdisk: create/delete/rename via alias == canonical; FILE:// disk fallback rejected Parse uniformly). The absent open-doc guard in those three ops is spelling-uniform and was W43-disclosed (caller contract: closed files) — not a W39-class bypass.
- did_create_files/did_delete_files/will_rename_files pass caller URIs verbatim in notifications: app callers pass canonical path_to_file_uri and servers Url-parse on receipt; no local lookup, no asymmetry filed.
- Beyond-row changes by merge (git show <merge>^1..<merge> for 6e3c1bc..a3fbb4a): a3fbb4a none beyond the disclosed verbatim-first generation redesign + serial test line; fdb0488 (W32) breaking CompletionOut API + additional_text_edits (unconvertible dropped, never fabricated) + prepare_rename/prepareProvider parsing (bool-only) + mock scripts — edges are W45-01; 3884a9d diagnostics publish/clear canonicalization and did_open holding uri_index across insert (both reviewed W39); 9c702de validation-without-open-doc and old-key canonical fallback (reviewed W37/W39); earlier merges' beyond-row items stand per W33-W39.

## Red-proof results (HEAD test file copied into scratch worktrees, --release, sources as-of parent; worktrees removed)

- On a3fbb4a^1=ff250da (red-base-w43.txt): w39_r1 RED "version_of(space-form) missed the open document, got Ok(None)" (left Ok(None), right Ok(Some(1))); w39_r2 RED "generation(file:///my file.rs) missed canonical diagnostics, generation=0 uri_generation=1". 0 passed / 2 failed.
- On 9c702de^1=c1f4b5d with 3884a9d test file (red-base35-w36.txt): all 5 w36 tests RED (verbatim open x2, rename-to-held true, invalid rename true/()) — W35-01..03 discrimination intact.
- R3 (serial): no deterministic red exists (test-only change); evidence is the W39 guard flake (o1 switches=21 with w38_r1 parallel) + serial-audit.txt + green debug/release suites here.

## Guards (HEAD 41d8597; loads 0.8-4.1 across runs)

- Crate debug --all-targets: 125 passed + 1 ignored (63+3+33+25+1). Release --all-targets: 125 passed + 1 ignored. Release --ignored: real rust-analyzer 1 passed (5.08s).
- Fuzz: c1_multi_edit_text_oracle PROPTEST_CASES=12000000 --release, 160.13s, 0 failures.
- Workspace debug --no-fail-fast: 811 passed / 0 failed / 6 ignored, exit 0 (brief's 804 at a989331 +7 = W42 bench merge 4882ce4, the only crates change a989331..HEAD; lsp diff vs a3fbb4a empty).
- Clippy --workspace --all-targets -- -D warnings exit 0; fmt --check exit 0. TLC not run: grep 0 hits for canonical/generation/FileOps/prepareRename in specs/tla/LspSync.tla (same call as W33-W39).
- Shared-target incident (recorded, not a finding): first release run in $HOME/cache/w45-review-lsp-target (previously used for base worktrees) failed to compile against stale pre-W32 artifacts (CompletionOut missing; same reuse class W39 recorded; tree clean throughout). Rerun in fresh own dir w45-review-lsp-target2: green (guard-crate-release.txt; failed log kept as guard-crate-release-sharedtarget-fail.txt).

## Re-measured numbers (W29 probe rebuilt under research/probes/w45-review-lsp/w29probe/; load 4.03 at start)

- didchange_current_1mb p50 217.8µs / min 216.8µs (W30 note 238.9/230.2, W39 rerun 240.4/232.8) reproduces under the 250µs gate — no regression. idle_real_client 3 voluntary switches/10s exact (note 3/10s).

## For the owner

1. Fix W45-01 (bare-bool prepareRename decode + defaultBehavior:false must not fall back locally) when next touching prepare_rename; no other lsp change needed — W39-01..03 are closed and the verbatim sweep is clean.
2. docs/prd/060 §9: W43's suggested generation/FileOps canonicalization sentence is accurate as shipped (verbatim-hit keeps o11 zero-alloc); optionally note prepareRename boolean handling once W45-01 is fixed.
3. Scratch base worktrees ($HOME/cache/w45-w45-review-lsp-base, -base35) removed; sibling untracked files (w45-review-app probes) untouched.
