# Track F — claims and consistency audit (worker brief)

Read-only. Write exactly one file: `research/claims-audit.md`. Do not edit docs.

Inputs: every file under `docs/` and `research/` (A/B/C/fff/synthesis), `specs/tla/`, `benchmarks/README.md`.

Job: an adversarial audit of claims and consistency.
1. Extract every numeric claim and budget (startup, latency, memory, state counts, benchmark numbers).
   Table: claim, file:line, source cited, dated?, method?, verdict (SOURCED / VENDOR / PROPOSED /
   UNSOURCED / CONTRADICTED).
2. Cross-document contradictions: features vs milestones, platforms, P0/P1, update policy, memory,
   debounce, TLA names, links. One row each with both locations.
3. Terminology drift (Editor vs editor, nshm vs module, fff-search vs fff-core, DocSync vs BufferEdit).
4. Broken/weak links, anchors, duplicated facts (one fact one home violations).
5. Missing acceptance criteria for P0 features (list IDs).
6. Top 15 fixes ranked by impact, each with exact edit suggestion.

Rules: verify links by reading the filesystem; cite exact `path:line`; no subagents; no edits.
Aim 200–350 lines. Print CLAIMS_AUDIT_DONE when finished.
