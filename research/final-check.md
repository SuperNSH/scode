# Track H — final convergence check

| | |
|---|---|
| Status | Final check (read-only inputs; this file is the only output) |
| Owner | Track H worker |
| Last updated | 2026-12-14 |
| Depends on | `docs/README.md`, `docs/prd/*.md`, `docs/adr/*.md`, `docs/project-structure.md`, `specs/tla/README.md`, `benchmarks/README.md`, audits in `research/` |

## 1. Factual contradictions inside `docs/`

| # | Contradiction | A | B |
|---|---|---|---|
| 1 | Folding: "folded state survives edits by anchor" vs "not preserved across edits; typing inside unfolds it" | `docs/prd/010-product-scope.md:109` | `docs/prd/050-syntax-intel.md:116-118` |
| 2 | Indent: supply fold/indent/bracket data, `indents.scm`, MVP "bracket/indent data" vs no indent-hint API, "do not claim it in M1" | `docs/prd/050-syntax-intel.md:30,42`; `docs/README.md:87` | `docs/prd/050-syntax-intel.md:119-121` |
| 3 | A11y: "only a label + text-input focus" vs text-input value is the whole document per read | `docs/prd/020-ux-spec.md:258-259` | `docs/prd/040-editor-substrate.md:46` |
| 4 | Delta ask: edits "from existing `Change`s" vs edits must carry inserted text, not current `Change` range+len | `docs/prd/130-roadmap.md:192-193` | `docs/adr/0002-editor-delta-contract.md:15-17` |
| 5 | Search: "via `fff-grep`" (also `docs/prd/130-roadmap.md:48`, `docs/project-structure.md:25`) vs no direct `fff-grep` dependency | `docs/prd/010-product-scope.md:141` | `docs/prd/090-workspace-io.md:87`; `docs/adr/0010-file-index.md:18` |
| 6 | Crate graph `SYN --> LANG` vs table: `scode-languages` depends on syntax, proto | `docs/prd/030-architecture.md:92` | `docs/prd/030-architecture.md:114` |
| 7 | LMDB unavailable → IgnoreIndex fallback vs ranking degrades, "search still works" | `docs/prd/090-workspace-io.md:200` | `docs/prd/090-workspace-io.md:71-72` |
| 8 | Benchmark `schema: 1` claimed identical, but benchmarks shape has `scenario` and 100 shape does not | `benchmarks/README.md:63,75` | `docs/prd/100-performance.md:122-128` |

## 2. Broken relative links or anchors

NONE — every relative Markdown link and anchor in `docs/`, `specs/tla/README.md`, and `benchmarks/README.md` resolves (mechanical check over 28 files against filesystem + heading slugs).

## 3. NSH/fff claims the source audit marks WRONG, still in docs

| Audit row | Still in docs |
|---|---|
| C23 PARTIAL/WRONG (`research/nsh-source-audit.md:53`): delete "exactly once" | `docs/prd/080-ui-nsh.md:74-75` "call `present*`/`hide*` exactly once per id" |
| C35 WRONG, indent part (`research/nsh-source-audit.md:65`): no per-line indent API | `docs/prd/050-syntax-intel.md:30,42`; `docs/README.md:87` (see §1 row 2) |

Pure-WRONG C14, C20, C30, C31, C36: NONE remaining — echoing-controlled default, awaited ref methods, undoable `setValue`, app-side definition navigation, and the 8-token ceiling are all corrected in current docs.
PARTIAL-marked residues (record only): `docs/prd/080-ui-nsh.md:27` `keymap.load` (audit C42, `research/nsh-source-audit.md:72`); `docs/prd/030-architecture.md:167` "Editor diff by id" (audit C24, `research/nsh-source-audit.md:54` — Editor wholesale-replaces, no diffing).

## 4. P0 rows in `010-product-scope.md` with no measurable criterion at all

Criterion: no quantitative pass/fail threshold in the row; the default test mapping (`docs/prd/010-product-scope.md:71-75`) supplies a test type, not a threshold. Rows (register at `docs/prd/010-product-scope.md:83-168`):

F-01, F-05 ("50 tabs no jank" unquantified), F-06, F-07, F-20, F-21, F-23 (measurement named, no threshold), F-25, F-26, F-27, F-28, F-41, F-45, F-46, F-47, F-48 ("when possible" unquantified), F-49, F-70, F-72, F-73, F-74, F-76, F-78.
Excluded (has threshold, count, or test tag): F-32 (one undo step), F-34 (first 8 KB), F-79 (last 20), F-89 (`(test: …)`).

BLOCKED: `docs/prd/080-ui-nsh.md:74-75` "exactly once" request protocol (audit C23)
