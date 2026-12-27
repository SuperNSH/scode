# Nightly TLA+ configs

Larger bounds than the CI configs in `..`; `../run.sh` only runs `../*.cfg`. Run one with:

```sh
cd .. && java -Djava.io.tmpdir="$TMPDIR" -cp "$TLA2TOOLS_JAR" tlc2.TLC -cleanup -config nightly/ServiceLifecycle.two-docs.cfg ServiceLifecycle.tla
```

| Config | Difference from CI | Last measured |
|---|---|---|
| `ServiceLifecycle.two-docs.cfg` | `Docs = {0, 1}` (two documents interleaving against one reaper) | 2026-12-22, tla2tools 2.19: green, 42,509,125 generated / 4,421,745 distinct, 30 min 52 s — **on the pre-audit-v3 model**. 2026-12-24: the config lists the seven invariants of the audit v3 sync, but the sync's pass-2 model (request scopes, scoped-cancel marks, reported groups) is ~50× the CI state space (one document: 1.7 M states, 45 s), so the two-document run is no longer tractable at these bounds; a run on the pass-1 model alone reached 11.2 M distinct states in 15 min before its state pool was deleted by a `-cleanup` of another TLC run in the same directory. Run nightly with `MaxReq = 1` or accept the CI bounds (`research/notes/audit-v3-fix-docs-tla-sync.md`, follow-ups) |
