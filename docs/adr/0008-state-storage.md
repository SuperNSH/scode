# ADR-0008 — JSON state first, SQLite only when needed

- Status: Proposed
- Date: 2026-12-14

## Context

State is small (UI geometry, recents, sessions, trust). The file index is in-memory (optional
rkyv snapshot); fff uses two small LMDB envs only for frecency and query history. A SQL database
adds migrations, locking and corruption handling we do not need yet.

## Decision

- JSON/JSONC files for settings/state/sessions with schema versions and atomic writes.
- LMDB via `scode-index` only for frecency/query history (external format, resettable, ≤24 MiB).
- SQLite only if: session/history state exceeds 50 MB, session restore exceeds 100 ms, or search
  history needs queries; then one `state.db` with migrations.
- Corrupt state is backed up and ignored, never blocks startup.

## Consequences

- Simple, inspectable, portable state; no SQL database in v1 (LMDB is a small cache, not state).
- Large recents/history could grow; capped (20 recents, 100 sessions, 50 search entries).
