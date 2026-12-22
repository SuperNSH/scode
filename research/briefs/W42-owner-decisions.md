# W42 — `w42-owner-decisions`: consolidate every owner decision into one document (read-only)

| | |
|---|---|
| Status | active |
| Owner | orchestrator (t5g) |
| Last updated | 2026-12-16 |
| Depends on | every `research/notes/w29-*.md`, `w30-*.md`, `w31*-*.md`, `w32-*.md`, `w33-*.md`…`w38-*.md` present, `research/notes/ROOT-CORE-SUMMARY.md` (§12 owner items), `docs/adr/0013-shared-editor-document.md`, AGENTS.md |

Write `/home/thragg/nsh/scode/research/notes/OWNER-DECISIONS.md`: one numbered table of every decision the
owner must make, deduplicated, each row: id, area (PRD/ADR chapter + line to amend), the decision in one
line, the **exact proposed text** quoted from its source, source note and section, what it blocks (M1 gate,
budget verdict, bridge, release), and the default if undecided. Group: budgets (register_pack, reparse p95,
first-results method, idle CPU after open, keystroke typing-path line from ADR-0013), ADRs (0004, 0008, 0010,
0012 fork pin, 0013 fork hosting), PRD amendments (060 §6/§9, 090 §3/§6/§10/§13, 100 §2/§5, 030 §7, 080 §3,
050 §4/§8), and the START-HERE gate. Read-only everywhere; write only that file. Verify each quoted line
exists at the cited path (mark unverified otherwise). ≤ 150 lines. No subagents.
Finish with exactly `hc send t5g 'w42-owner-decisions: DONE <n_decisions> <n_groups>'` — then stop.
