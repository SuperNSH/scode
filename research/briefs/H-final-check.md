# Track H — final convergence check

Read-only. Write exactly one file: `research/final-check.md`.

Read: `docs/README.md`, all `docs/prd/*.md`, `docs/adr/*.md`, `docs/project-structure.md`,
`specs/tla/README.md`, `benchmarks/README.md`, and the audits (`claims-audit.md`,
`nsh-source-audit.md`, `fff-integration.md`, `verification-pass.md`).

Do only four checks; do not restyle or rewrite:
1. Factual contradictions inside `docs/` (one row per pair, path:line both).
2. Broken relative links or anchors.
3. Claims about NSH/fFF that the cited source audit marks WRONG and that still appear in docs.
4. P0 rows in `010-product-scope.md` with no measurable criterion at all.

If a check has no findings, write `NONE` for it. End with a verdict line: `READY` or `BLOCKED: <one item>`.
Maximum 60 lines. No subagents. Print FINAL_CHECK_DONE when the file is written.
