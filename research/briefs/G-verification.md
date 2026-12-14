# Track G — verification pass after corrections (worker brief)

Read-only. Write exactly one file: `research/verification-pass.md`.

Inputs: current `docs/README.md`, `docs/prd/*.md`, `docs/adr/*.md`, `specs/tla/*`,
`benchmarks/README.md`, and the three audits (`research/claims-audit.md`,
`research/nsh-source-audit.md`, `research/fff-integration.md`).

Job: verify that the corrections the audits demanded actually landed, and find what is still wrong.
1. For each top-15 item in `claims-audit.md` §6 and each "must-fix" in `nsh-source-audit.md` §7:
   state APPLIED / PARTIAL / NOT APPLIED with current `path:line` evidence.
2. Re-run the contradiction scan: feature priority vs milestones, platform scope, mode default,
   async ref calls, token classes, fold/indent claims, fff storage/features, settings precedence,
   update policy, budgets, terminology. Report only remaining issues.
3. Check the fff integration decisions against `fff-integration.md` §8 (exact features, LMDB layout,
   signal/panic hooks, ignore gap, debounce, cap). Flag drift.
4. New issues introduced by the edits (broken links, contradictory sentences, wrong numbers).
5. Top 10 remaining fixes, ranked, with exact replacement text where possible.
6. A one-line verdict: is the PRD now safe to start M1, or what single item blocks it?

Rules: cite `path:line`; no numbers without source; no subagents; no edits. Aim 150–250 lines.
Print VERIFY_DONE when finished.
