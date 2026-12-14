# Track H — final re-check (2)

| Status | Re-check of research/final-check.md §1, §3 residues, §4 BLOCKED only |
| Last updated | 2026-12-14 |
| Depends on | research/final-check.md; cited docs only |

## 1. Contradictions

1. Folding — APPLIED: 010:109 "hint (typing inside unfolds), re-asserted via foldRanges" matches 050:115-117 "not preserved... unfolds... hints, re-assert".
2. Indent — STILL BROKEN: 050:118-121 says no indent-hint API / do not claim in M1 / indents.scm future-only, and README:87 defers fold/indent to P1, but 050:30 still "Provide fold/indent/bracket data to the Editor (props or query output)" (also 050:12, 050:164 "Fold/indent query").
3. A11y — APPLIED: 020 §16 now "label + text-input value returns whole document per read" matches 040:46 G3 same wording.
4. Delta ask — APPLIED: 130:192-193 now "onChange({value, edits}) with inserted text (extend Change...)" matches ADR-0002:15-17 "carries inserted text, not Change range+len".
5. Search — APPLIED: 010:141, 130:48, project-structure:25 now "fff-search grep engine"; 090:87 and ADR-0010:18 "no direct fff-grep dependency".
6. Crate graph — APPLIED: 030 graph now LANG --> SYN; 030:114 table scode-languages depends on syntax, proto.
7. LMDB — APPLIED: 090:71-72 ranking degrades/search still works; §14 LMDB unavailable = noop+warning, IgnoreIndex only if index init fails.
8. Benchmark schema — APPLIED: benchmarks/README:63 and 100:122 both schema 1 with scenario and same keys.

## 2. NSH residues

- Exactly-once — APPLIED: 080:74-75 now "present* once per id, hide* only when superseding; Editor drops stale" — no "exactly once".
- Indent — STILL BROKEN: same residual as #2 (050:30,12,164 vs 050:118-121).

## 3. BLOCKED item

- BLOCKED exactly-once (080:74-75, audit C23) — APPLIED/cleared, same evidence as above.

Verdict: BLOCKED — indent (#2/residue) still broken; all other re-checked items applied.
