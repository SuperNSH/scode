# Nightly TLA+ configs

Larger bounds than the CI configs in `..`; `../run.sh` only runs `../*.cfg`. Run one with:

```sh
cd .. && java -Djava.io.tmpdir="$TMPDIR" -cp "$TLA2TOOLS_JAR" tlc2.TLC -cleanup -config nightly/ServiceLifecycle.two-docs.cfg ServiceLifecycle.tla
```

| Config | Difference from CI | Last measured |
|---|---|---|
| `ServiceLifecycle.two-docs.cfg` | `Docs = {0, 1}` (two documents interleaving against one reaper) | 2026-12-22, tla2tools 2.19: green, 25,121,321 generated / 2,810,965 distinct, 14 min 36 s |
