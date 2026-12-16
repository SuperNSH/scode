# ADR-0013 — One document: the editor's rope is the IDE's rope

- Status: Accepted (owner decision, 2026-12-16)
- Date: 2026-12-16
- Deciders: owner, lead
- Depends on: ADR-0002 (superseded in its interim part), ADR-0011, ADR-0012, `research/supercode-optimizations-brief.md`

## Context

ADR-0002 kept the Editor as the owner of the buffer and gave `scode-app` a second rope (`ShadowDoc`) that
mirrors it through the whole-value `onChange` echo, inferring deltas by diff below 256 KB until an upstream
delta event lands. It named the price: one whole-value copy per keystroke and "a memory blocker".

The W29/W30 passes measured what that costs on the core side (keystroke conversion 812 → 81 µs at 10k
lines) but cannot remove what happens upstream: `Buffer::text()` flattens the rope for `report_text` on
every change (`references/nsh` `crates/nsh-base/src/editor/buffer.rs:168`), the controlled-value echo may
hash the previous full string, and the accessibility binding rebuilds an `Arc<str>` from `ed.text()` on every
`text_rev` bump — including layout-only bumps (`view.rs:180`). At the brief's 10 MiB / 64-byte fixture that is
a full-document string per keystroke; 500 insert/backspace pairs would move ≈ 9.77 GiB of logical text.

The owner's standing rule for this project: **when RAM and CPU trade off, CPU wins** (battery). RAM is
bounded separately (ADR-0013 §Consequences, step 5 of the brief).

## Decision

Adopt the brief's architecture — **one document per open file, owned by a shared `EditorDocument` in
`nsh-base`**, consumed by the editor's views and by Supercode's Rust services alike:

1. **Edits apply once, at the mutation site** (typing, paste, IME commit, `EditorRef::edit`, undo/redo).
   Every accepted edit publishes an ordered `EditBatch { document_id, base_revision, new_revision,
   changes: [{ start_byte, end_byte_exclusive, inserted_utf8 }] }` to registered **native** consumers.
   No QuickJS hop, no flatten, no hash, no JS conversion on the typing path.
2. **Snapshots, not copies.** Consumers read an immutable, revisioned snapshot of the same rope
   (UTF-16 length, range lookup, explicit full-value fallback). A full string exists only while a consumer
   that needs one holds it (one lazily materialized `Arc<str>` per content version, released on edit).
   Content revision is separate from layout/selection/decoration revisions.
3. **The cores stay nsh-free.** `scode-proto` defines the document-source abstraction (snapshot + revision +
   `EditBatch` subscription); `ext/scode-native` implements it over `EditorDocument`. `scode-doc`'s `ShadowDoc`
   remains as the headless implementation (tests, D1 script, no-editor contexts) — the second rope exists
   only where there is no editor to share with.
4. **Upstream, pinned.** The change lives in a fork of `longbridge/nsh` (branch `scode/shared-document`),
   pinned by commit in `Cargo.toml`/`tools/fetch-nsh.sh`; `references/nsh` is fetched from that fork at that
   commit. Every patch is a standalone commit with its own tests so it can go upstream piecemeal
   (brief §"Upstream boundaries").

Options considered:

| Option | Per-keystroke CPU (10 MiB doc) | RAM | Cost |
|---|---|---|---|
| A. delta event through `onChange` (ADR-0002 ask) | flatten per keystroke stays; value+edits cross JS; mirror re-applies | 2 ropes | none upstream beyond the event |
| **B. shared `EditorDocument` (chosen)** | one rope edit + delta fan-out; flatten only when a consumer needs it | 1 rope | nsh-base + nsh-core patches, a pinned fork |
| C. Rust→Rust delta hook, mirror kept | one rope edit + a second apply; echo hashing stays unless patched | 2 ropes | a smaller nsh-base patch |

B is the least-CPU design and the only one that removes the flatten and the echo hashing entirely; under
the owner's rule it wins regardless of its engineering cost.

## Consequences

- Typing path budget (PRD 100 §2 keystroke class) gains a new, stricter line: **zero full-document string
  creations, zero whole-text hashes and zero bytes of full text crossing into JS per accepted revision**
  when no consumer needs the full value; measured separately when one does.
- `scode-app` loses its mirror when an editor is attached: `document_edited`/`apply_edits` become thin
  adapters over the shared handle; the Editor-ownership invariant stays (the editor applies; the app reads
  snapshots and edits through `EditorDocument::edit`).
- A pinned fork must be carried: `tools/fetch-nsh.sh` + the commit in the ADR; every patch must apply
  cleanly to upstream `main` or be rebased at each NSH release (ADR-0012 pin discipline).
- Accessibility keeps today's full-value fallback on unconverted platforms; it is never disabled for a
  benchmark (brief step 3).
- The brief's measurement plan becomes the typing-path acceptance method: input replay through the
  mounted controller at the five fixture sizes, p50/p95/p99 input-to-presented-revision, CPU per 1 000
  edits, flatten count and bytes per revision, with and without full-value consumers.

## Evidence

- `research/supercode-optimizations-brief.md` (owner-provided, 2026-12-16).
- `research/notes/w29-perf-app.md` (mirror cost at 10k lines), `research/notes/w29-bind.md` §1
  (whole-value echo through the bridge), `research/notes/w29-uiready.md` §6 step 4.
- Upstream facts at `references/nsh` `d972f1e`: `buffer.rs:168` (`text()` = `rope.to_string()`),
  `once.rs:55` (`has_listeners` is any-event), `view.rs:180/200/294/382` (`text_rev` subscribers),
  `display.rs:575` (`DisplayMap::edited`).
