# Track S — synthesis and PRD review (orchestrator brief)

You are the orchestrator for scode (SuperCode), a dead-simple, dead-fast NSH IDE. Your job here is
**review and synthesis**, not implementation. Write exactly one file: `research/synthesis.md`.
Do not modify code, docs, specs or references.

## Read first (all of it)
- `AGENTS.md`
- `research/reference-mining.md` (542 lines)
- `research/web-research.md` (769 lines)
- `research/nsh-integration.md` (688 lines)
- `research/fff-analysis.md`
- `docs/README.md` and every `docs/prd/*.md` chapter
- `docs/project-structure.md`, `docs/adr/*.md`, `specs/tla/README.md`, `benchmarks/README.md`

## Output: research/synthesis.md

1. **Verdict** — Is this PRD internally consistent, implementable and appropriately scoped?
   Yes/no with evidence. State the single biggest strength and the single biggest weakness.
2. **Corrections** — Contradictions, stale claims, wrong numbers, broken links, or decisions that
   research does not support. Format: `path:line` → quote → why it is wrong → proposed fix. Aim for
   completeness; this list drives the next edit pass.
3. **Research → decision trace** — Table: finding (with source) → decision it changed → where it
   lives. At minimum: built-in Editor, fff, licenses (Zed GPL), NSH gaps, perf numbers.
4. **Decision matrix** — Score the five key decisions (editor substrate, delta contract, file index,
   extension runtime, desktop backend) against performance/simplicity/risk/ecosystem. Recommended
   option + trigger to revisit. Be opinionated; the PRD has proposals, you decide whether they hold.
5. **Top 10 open questions** — each with: why it matters, owner role, resolving test, deadline
   milestone, and what happens if unresolved.
6. **Missing or thin sections** — anything an implementation team will need that the PRD lacks
   (accessibility detail, release engineering, crash reporting, keybinding model, i18n, etc.).
   Propose where it belongs, not a full draft.
7. **M1 execution plan** — 8 tasks max, ordered, each with: scope, files/crates, acceptance test,
   demo contribution, dependencies. Fit within 4–6 agent-weeks; call out what to cut if only 3 weeks.
8. **Risk ranking** — top 8 risks from the docs, re-scored with your reasoning, plus any new risk
   the PRD misses.

## Rules
- Verify claims by reading the files; cite `path:line` for every correction.
- Do not invent numbers. If something is unverified, say UNKNOWN and name the test.
- Do not start subagents. Work alone.
- Timebox: 25 minutes. If you run out, prioritize §1, §2, §7.
- Finish by printing exactly `SYNTHESIS_DONE`.
