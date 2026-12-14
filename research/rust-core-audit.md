> **Post-audit correction (2026-12-14):** crates.io has no tree-sitter 0.28; the pin is **0.27.3** (default features). See `research/dependency-pin-check.md`.

# Track J — Rust text, syntax and diff cores audit

| | |
|---|---|
| Status | Research input (not a spec); decision-ready audit for ADR-0002 / ADR-0007 / ADR-0010 |
| Owner | Track J audit (worker brief `research/briefs/J-rust-core.md`) |
| Last updated | 2026-12-14 |
| Depends on | `docs/prd/030-architecture.md`, `docs/prd/050-syntax-intel.md`, `docs/project-structure.md`, `docs/adr/0002-editor-delta-contract.md`, `docs/adr/0007-tree-sitter-packaging.md`, `docs/adr/0010-file-index.md`, `research/fff-integration.md`, `research/nsh-integration.md` |
| Method | Source read-only in `references/` clones listed in §8. No builds or benchmarks run. No edits outside this file. |

Labels: **[verified]** = read at the cited `path:line`; **[vendor]** = claim by the upstream
project (README/docs/plots), not re-measured; **[assumed]** = inference, marked as such.
Paths are relative to the scode repo root. "No invented numbers": every quantity below is
either a source constant with a citation or a labelled vendor claim with its method.

## 0. Decision in one paragraph

`scode-doc` mirrors NSH's Editor with **ropey 1.6.1** (same rope family NSH/Helix already
use) plus **imara-diff 0.2.0** (already in nsh-base per brief and `research/nsh-integration.md:79`;
same version Helix pins at `references/helix/helix-core/Cargo.toml:47`) — one diff engine,
no second rope. `scode-syntax` uses **tree-sitter 0.28.0 + tree-sitter-highlight 0.28.0**
directly with statically linked grammar crates per ADR-0007; **tree-house is deferred to a
P2 spike** because it dynamic-loads grammars (conflicts with ADR-0007 v1 static decision)
and its source is not in this repo to audit. Rowan is **learn-only** (hand-written CSTs, no
tree-sitter grammars). Quick open stays on **fff's internal `neo_frizbee` via `scode-index`**
(no direct fuzzy dep there per ADR-0010); **`nucleo-matcher 0.3.1`** is added to
`scode-search` only for non-file fuzzy lists (command palette, symbols), with high-level
`nucleo 0.5.0` reserved for streaming pickers. `similar`, `crop`, `xi-rope`, VS Code piece
tree: learn or dev-oracle only in v1 (§5.3).

## 1. Text storage

Context that decides this section: scode does **not** own the Editor buffer; NSH does
(`docs/prd/030-architecture.md:112`, ADR-0001). So `scode-doc` needs a *mirror* for four
jobs only: (a) line-diff input for LSP sync until the ADR-0002 delta patch lands,
(b) a line index, (c) byte ↔ UTF-16 conversion for LSP positions, (d) cheap snapshots for
save/search invalidation. Editor-grade features (undo, piece-table splicing) are NSH's.

### 1.1 Comparison (verified constants; vendor figures labelled)

| | ropey | crop | xi-rope | Helix buffer | VS Code piece tree |
|---|---|---|---|---|---|
| Clone in tree | `references/ropey` @1992665 | `references/crop` @291ebca | `references/xi-editor` @a2dea30 | `references/helix` @ffcec2e | `references/vscode-textbuffer` @3bf3b90 |
| Package / version | `ropey` 1.6.1, MIT, rust-version 1.65 (`references/ropey/Cargo.toml`) | `crop` 0.4.3, MIT, edition 2024, rust-version 1.85 (`references/crop/Cargo.toml`) | `xi-rope` 0.3.0 (`references/xi-editor/rust/rope/Cargo.toml:7`), Apache-2.0 | workspace MPL-2.0, version 25.7.1 (`references/helix/Cargo.toml`) | `@vscode/textbuffer` 1.0.0, MIT (`references/vscode-textbuffer/package.json`) |
| Primary index unit | Unicode scalar (`char`) indices; byte/line/UTF-16 are conversions (`references/ropey/src/rope.rs:343` insert by `char_idx`) | UTF-8 byte offsets (`references/crop/src/rope/rope.rs:354` insert, `:702` replace by byte range) | Byte offsets; non-boundary offsets invalid (`references/xi-editor/rust/rope/src/rope.rs`, `BaseMetric`) | ropey `char` indices via re-export (`references/helix/helix-core/src/lib.rs:48`) | UTF-16 code units (JS string indices); `getOffsetAt(line,column)` (`references/vscode-textbuffer/src/pieceTreeBase.ts:394`) |
| Chunking | B-tree-ish nodes target 1024 B total (`references/ropey/src/tree/mod.rs:37` `TARGET_TOTAL_SIZE`); `MAX_BYTES` derived `:71`, `MIN_BYTES = MAX_BYTES/2 − MAX_BYTES/32` `:83` | B-tree of gap-buffer leaves; release `MAX_BYTES = 2048` (`references/crop/src/rope/gap_buffer.rs:25`); `min_bytes() = MAX_BYTES/4` (`:592`) | Leaves `MIN_LEAF = 511`, `MAX_LEAF = 1024` bytes (`references/xi-editor/rust/rope/src/rope.rs:34`) | Inherits ropey (above) | Pieces over string buffers; `AverageBufferSize = 65535` (`references/vscode-textbuffer/src/pieceTreeBase.ts:15`), split at that size (`:895`) |
| Line index | Built-in: `len_lines()` (`references/ropey/src/rope.rs:247`), `line_to_char` (`:763`), `char_to_line` (`:689`). Line-break set by features (see below) | Built-in: `line_len()` (`references/crop/src/rope/rope.rs:520`), `byte_of_line` (`:126`), `line_of_byte` (`:548`). LF/CRLF only (`references/crop/README.md` comparison) | `RopeInfo { lines, utf16_size }` accumulated per node (`references/xi-editor/rust/rope/src/rope.rs:120`) | ropey + `helix-stdx` rope extensions | `getLineCount()` (`pieceTreeBase.ts:522`), `getLineContent(n)` (`:529`), per-buffer `lineStarts` arrays |
| UTF-16 | Always tracked (`utf16_surrogates` per node): `len_utf16_cu()` (`rope.rs:261`), `char_to_utf16_cu` (`:706`), `utf16_cu_to_char` (`:727`) | Only with feature `utf16-metric` (off by default): `utf16_len()` (`references/crop/src/rope/rope.rs:755`), `byte_of_utf16_code_unit` (`:164`), metric in `references/crop/src/rope/metrics.rs:584` | Tracked in `RopeInfo.utf16_size` (above); conversions via `Metric` trait (`references/xi-editor/rust/rope/src/tree.rs:148`) | ropey UTF-16 (above) | Native: text *is* UTF-16; no conversion needed, byte offsets derived instead |
| Edit cost | Logarithmic tree edits; vendor: "single-digit microseconds" even at multi-GB sizes (`references/ropey/README.md:51`) | Logarithmic B-tree insert/delete/replace (`references/crop/src/lib.rs` module docs) | Logarithmic (`rope.rs` module docs: most ops O(log n)) | ropey cost model | RB-tree piece edits over immutable original buffer + change buffer |
| Memory / clone | Vendor: ~10% load overhead, clone shares data (`references/ropey/README.md:117` 100 MB → ~110 MB; `:120` clone 8 B) | Vendor: clone = 16 extra bytes, copy-on-write (`references/crop/README.md:26`) | Persistent/immutable sharing via `Arc` (module docs) | ropey sharing + `Tendril` (SmartString) inserts (`helix-core/src/lib.rs` Tendril alias) | Original buffer immutable; edits append to change buffer (piece-table idea, §1.3) |
| Maintenance | Single maintainer; minimal deps (`smallvec`, `str_indices`); active (HEAD at audit) | Single maintainer; newer (edition 2024); active | **Discontinued**: "currently discontinued… no new features" (`references/xi-editor/README.md:3`) | Active; ropey is its buffer (not a rival design) | Active Microsoft package; TypeScript, not a Rust crate |
| License | MIT (`LICENSE.md`) | MIT (`LICENSE`) | Apache-2.0 (`Cargo.toml`) | MPL-2.0 | MIT |

Ropey feature flags that matter: `default = ["unicode_lines", "simd"]`,
`cr_lines` recognises CR, `unicode_lines` recognises all Unicode line breaks
(`references/ropey/Cargo.toml:16`). Helix disables defaults and enables only `simd` at
workspace level, then opts into `unicode_lines` per-crate via its `unicode-lines` feature
(`references/helix/Cargo.toml` workspace deps; `references/helix/helix-core/Cargo.toml`
features) — i.e. Helix treats the line-break set as a deliberate, crate-local choice.
scode must do the same (§5.1): LSP lines split on LF / CRLF / CR, so `cr_lines` without
`unicode_lines` is the candidate configuration, to be confirmed against NSH Editor's own
line definition in the M1 spike (NSH Editor is ropey-based per nsh-integration:79, so the
mirror must match *its* feature set or line indices will drift on exotic breaks).

### 1.2 Per-candidate notes for scode-doc's four jobs

- **ropey** — (a) diff input: `lines()` iterator feeds a `TokenSource` directly (Helix does
  exactly this, §2.2). (b) line index: native (above). (c) UTF-16: native, always on, no
  feature to forget. (d) snapshots: cheap shared clones (vendor 8 B, README:120) — matches
  ADR-0002's need to retain/replace mirrors without copying megabytes. Cost: `char`-primary
  API means byte offsets (tree-sitter, LSP UTF-8 ranges) need `char_to_byte` conversions;
  both directions exist (`rope.rs:670` family). Chunk-fetch APIs (`chunk_at_byte` etc.) let
  hot paths avoid char→byte walks.
- **crop** — Byte-primary aligns with tree-sitter byte offsets and `String` internals;
  gap-buffer leaves make same-cursor typing O(1)-ish per leaf. UTF-16 costs a feature flag
  and a second summary field (`metrics.rs:21`). Vendor traces (Apr 2023, 2018 MacBook,
  crdt-benchmarks) show crop well ahead of ropey on char-by-char editing
  (`references/crop/README.md:131`: automerge-paper crop 12.39 ms vs ropey 44.14 ms)
  **[vendor]**. But scode-doc is a *mirror*, not the typing hot path — NSH Editor already
  paid the ropey typing cost. crop becomes interesting only if the §6 spike shows ropey
  mirror refresh (bulk `from_str`/insert of whole values) missing budget. Do not depend on
  both ropes (§5.3).
- **xi-rope** — The `Metric` trait (`tree.rs:148`) is the ancestor of crop's metrics design
  (crop README acknowledges the xi-rope `Metric` inspiration). No new dependency: project
  discontinued (README:3), edition 2018, old deps (`bytecount 0.6`). Learn-only.
- **Helix's buffer** — Not a fifth rope: it *is* ropey, re-exported
  (`helix-core/src/lib.rs:48`), plus `ChangeSet`/`Transaction` edit algebra and `Tendril`
  strings for inserts. Learn the edit algebra shape; do not import helix-core (MPL-2.0,
  editor-sized surface, wrong layering for a leaf crate).
- **VS Code piece tree** — TypeScript; cannot be a Rust dependency without a port. Its
  load-bearing ideas for scode: (1) immutable original buffer + append-only change buffer
  makes snapshots/undo cheap; (2) per-chunk `lineStarts` with EOL normalisation to a single
  style (`pieceTreeBase.ts:320` `normalizeEOL`). Idea (2) is already NSH Editor's problem;
  scode-doc should *match* NSH's EOL behaviour, not invent its own. Learn-only.

### 1.3 Recommendation (text storage)

Depend on **ropey** in `scode-doc` only (§5.1), configured `default-features = false,
features = ["simd", "cr_lines"]` pending the NSH line-definition check. Rationale: same
rope as NSH Editor and Helix → no conversion layer, shared mental model, UTF-16 always
tracked, snapshot clones cheap. Revisit crop only via the §6 benchmark gate; if adopted,
it replaces ropey (never both) and `utf16-metric` becomes mandatory.

## 2. Diff: imara-diff vs similar

### 2.1 Exact crates

| | imara-diff | similar |
|---|---|---|
| Clone / version | `references/imara-diff` @f02e46a; `imara-diff` **0.2.0**, Apache-2.0, edition 2021, rust-version 1.71, default feature `unified_diff`, deps `hashbrown >=0.15,<=0.16` + `memchr 2.7.4` (`references/imara-diff/Cargo.toml`) | `references/similar` @f30cd3d; `similar` **3.3.0** (`references/similar/Cargo.toml:3`), Apache-2.0, edition 2024, rust-version 1.85; default features `std`, `text`; optional `unicode`, `bytes`, `inline`, `hashbrown`, `serde` (same file) |
| Algorithms | `Algorithm::{Histogram (default), Myers, MyersMinimal}` (`references/imara-diff/src/lib.rs:176`) | `Algorithm::{Myers (default), RawMyers, Patience, Lcs, Hunt, Histogram}` (`references/similar/src/types.rs:110`) |
| API shape | Intern tokens first: `InternedInput` + `TokenSource`, then `Diff::compute(algorithm, &input)` (`lib.rs:252`), `hunks()` (`:363`), `count_additions/removals` (`:300`), `is_added/is_removed`, optional `unified_diff` printer | Text-first: `TextDiff::from_lines` (`references/similar/src/text/mod.rs:1058`), `TextDiff::configure()` (`:1051`) with `.deadline()`/`.timeout()` (`:400`), line/word/char/grapheme diffs, 3-way `merge` module |
| Large-edit behaviour | Designed for it: git/gnu-diff heuristics bound pathological cost; README warns char-level diff of whole files is slow and prescribes line-diff-then-refine (§2.2). Token cap via pointer compression: at most `2^31 − 2` tokens (`references/imara-diff/README.md:35`) | Heuristic Myers trades minimality for bounded work (types.rs docs); deadline APIs bound wall-clock instead. LCS is O(N·M) — small inputs only (algorithms/mod.rs guidance) |
| Vendor perf claim | Histogram 10–100% over its own Myers (`lib.rs:20`); "up to 30 times better than `similar`" on Linux-kernel version diffs (`lib.rs:23`); plots for Linux/Rust/VSCode/Helix (`plots/*.svg`, method in README:45) **[vendor]** | Criterion diffs + allocations benches (§6); no headline multiplier in README **[vendor method only]** |
| Already here | Yes: in nsh-base (brief; `research/nsh-integration.md:79`) and Helix `=0.2.0` (`helix-core/Cargo.toml:47`), lockfile-pinned (`references/helix/Cargo.lock:1829`) | Indirectly: tree-sitter workspace pins `similar 2.7.0` (`references/tree-sitter/Cargo.toml`) — a *different major* than this clone's 3.3.0. Duplicate-major risk (§5.3) |

### 2.2 The pattern scode should copy (Helix, verified)

Helix's `compare_ropes` (`references/helix/helix-core/src/diff.rs`) is the reference
two-level diff: Histogram line diff over ropey lines via a custom `TokenSource`
(`diff.rs:125`), indent-heuristic postprocessing, then Myers *character* diff only inside
changed hunks (`diff.rs:87`), skipping pure insertions/removals and very large hunks.
scode-doc's interim diff (ADR-0002: ≤256 KB only, removed when upstream deltas land)
should reuse this shape verbatim-in-spirit: line tokens from the ropey mirror, char refine
guarded by hunk size. That guard is what keeps per-keystroke diffing inside budget;
neither crate alone supplies it.

### 2.3 Recommendation (diff)

**imara-diff `=0.2.0`** in `scode-doc` (default features, i.e. `unified_diff` on — needed
for any diff UI/save view; drop it only if binary-size measurement says so). Reasons:
already in nsh-base (one version to audit), Helix-proven at this exact version, token-interning
API fits ropey-line input without copying text, heuristics bound pathological cases.
**similar: no direct dependency in v1.** Its deadline/timeout APIs and 3-way merge are real
advantages, but adopting it means a second diff engine plus a major-version split against
tree-sitter's 2.7.0 pin. Permit `similar` as a *dev-dependency oracle* in `scode-bench`
tests (compare edit scripts on fixtures), and revisit only if background-diff cancellation
becomes a hard requirement that imara lacks.

## 3. Incremental syntax

### 3.1 tree-sitter in this clone (verified)

- Workspace version **0.28.0**, MIT, rust-version **1.92** (`references/tree-sitter/Cargo.toml:22`).
  The 1.92 MSRV is a toolchain-floor decision: scode must confirm its pinned toolchain
  satisfies it before adopting (§5.2 risk).
- Core crate `tree-sitter` (`lib/Cargo.toml`, version.workspace), highlight crate
  `tree-sitter-highlight` (`crates/highlight/Cargo.toml`, same workspace version; workspace
  pins at `Cargo.toml:126`).
- ABI: `TREE_SITTER_LANGUAGE_VERSION = 15`, `TREE_SITTER_MIN_COMPATIBLE_LANGUAGE_VERSION = 13`
  (`references/tree-sitter/lib/include/tree_sitter/api.h:29`). Rust mirrors:
  `LANGUAGE_VERSION` (`references/tree-sitter/lib/binding_rust/lib.rs:59`),
  `MIN_COMPATIBLE_LANGUAGE_VERSION` (`:64`). `Parser::set_language` rejects grammars
  outside 13..=15 (`:784`). **Pack rule: every bundled grammar must report ABI 13–15;
  CI asserts it (§7).**
- Incremental core: `Tree` (`:103`) + `Parser::parse(..., old_tree)` (`:932`) +
  `Tree::edit(&InputEdit)` (`:1543`); `InputEdit` carries byte + point ranges (`:126`).
  Highlighting: `Highlighter` (`references/tree-sitter/crates/highlight/src/highlight.rs:136`),
  `HighlightConfiguration` (`:114`), event stream `highlight()` (`:408`).
- Helix does **not** use these crates directly: its `Cargo.lock` has no `tree-sitter`
  package; instead `tree-house 0.4.0` + `tree-house-bindings 0.3.2`
  (`references/helix/Cargo.lock:2922`), where bindings pull `cc` + `libloading`
  (dynamic grammar loading). Helix wraps it behind `Syntax::new/update` with a 500 ms
  parse timeout (`references/helix/helix-core/src/syntax.rs:518`) and generates
  `InputEdit`s from its `ChangeSet` (`:537` area). tree-house source is **not** in
  `references/` — everything above about it is via Helix usage + lockfile **[verified
  indirect]**; its internal quality is unaudited here.

### 3.2 Rowan as alternative CST

Rowan 0.18.0-alpha.2, MIT OR Apache-2.0 (`references/rowan/Cargo.toml`): `SyntaxNode`/
`SyntaxToken` over immutable green trees (`references/rowan/src/api.rs:16`), built by hand
via `GreenNodeBuilder`. It has no tree-sitter grammars, no incremental reparse from text
edits, and no query/highlight engine — the parser supplies tokens and Rowan supplies the
lossless tree + cursor algebra (rust-analyzer model). For scode-syntax, whose grammars are
tree-sitter C libraries (ADR-0007), Rowan would mean writing and maintaining hand parsers
per language. **Verdict: do not depend.** Learn only: checkpoint/rollback-shaped green-tree
editing is the right mental model if a future hand-written grammar (e.g. a tiny config DSL)
ever needs lossless CSTs — revisit then, behind the same `scode-syntax` internal trait.

### 3.3 Recommendation (syntax)

v1 (`scode-syntax`): **tree-sitter + tree-sitter-highlight 0.28.0, grammars statically
linked** per ADR-0007 (six P0 packs, feature-gated only on size evidence). Implement
injection handling minimally inside `scode-syntax` (queries compiled at startup, failure
disables the aspect — already ADR-0007). **tree-house: P2 spike only**, gated on (a) source
becoming auditable (vendor or clone it), (b) measured injection/highlight deficit vs direct
tree-sitter-highlight, (c) explicit ADR-0007 amendment accepting dynamic loading risks.
Until then the swap stays possible because Helix proves the wrapper shape
(`Syntax::{new, update, layer}`) — scode-syntax should expose an equivalent internal trait
so callers never name tree-house types.

## 4. Fuzzy matching: nucleo vs fff's frizbee

| | nucleo (direct) | neo_frizbee via fff |
|---|---|---|
| Crates | `nucleo` 0.5.0 + `nucleo-matcher` 0.3.1, both MPL-2.0 (`references/nucleo/Cargo.toml`, `references/nucleo/matcher/Cargo.toml`) | `neo_frizbee 0.13.3`, pinned by fff workspace (`references/fff/Cargo.toml:42`, lockfile `references/fff/Cargo.lock:2674`). License not verifiable from this clone (no frizbee source in `references/`) — **must check before any direct dep** |
| Layers | High-level `Nucleo<T>` worker: `snapshot()` (`references/nucleo/src/lib.rs:342`), `tick(timeout)` (`:395`), lock-free injector; low-level `nucleo-matcher` `Pattern`/`Atom` synchronous scoring | Internal to fff: fff-core scores chunked paths with `neo_frizbee::Matcher` (`references/fff/crates/fff-core/src/score.rs:13`) |
| Vendor perf | "often around six times faster" than skim/fuzzy-matcher (`references/nucleo/README.md:10`); kernel-tree microbench table (`:32`) **[vendor]** | fff vendor claims audited in `research/fff-integration.md` (not re-measured) |
| Guidance in-source | nucleo-matcher docs: for >~100 items use high-level nucleo, not matcher in UI loop (`references/nucleo/matcher/src/lib.rs` crate docs) | n/a (fff owns threading/indexing) |

Helix usage shows both layers correctly: synchronous `nucleo-matcher` via its re-export
for small lists on the current thread (`references/helix/helix-core/src/fuzzy.rs:3`,
with an explicit "not for large lists" comment), high-level `nucleo` for the file picker.

**Decision:** quick open (files) = fff/frizbee through `scode-index` only — adding nucleo
there would create two ranking engines for one list. **Use nucleo directly when** the list
is *not* files: command palette, symbol outline, settings — items already in memory.
Rule: small/in-memory lists → `nucleo-matcher` synchronous (Helix fuzzy.rs pattern);
large/streaming lists (≫1k items, results while typing, background filtering) →
`nucleo` worker with `tick/snapshot`. MPL-2.0 note: file-level copyleft — isolate in
`scode-search`, never modify nucleo sources in-tree without legal review, and record the
`cargo-deny` allowlist entry explicitly (§5.2).

## 5. Crates to add / avoid

Exact pins use `=` for 0.x crates (project precedent: ADR-0010 pins fff `=0.12.0`).
Versions below are the audited clone versions; all must be re-confirmed at scaffold time
against crates.io.lock resolution.

### 5.1 `scode-doc` (leaf: no tree-sitter/tokio/nsh in public API, project-structure rule 1)

```toml
# crates/scode-doc/Cargo.toml
[dependencies]
scode-proto = { path = "../scode-proto" }
ropey = { version = "=1.6.1", default-features = false, features = ["simd", "cr_lines"] } # MIT
imara-diff = { version = "=0.2.0" } # Apache-2.0; default features (unified_diff)
```

Why: ropey = mirror + line index + always-on UTF-16 + cheap snapshots (§1.3); feature set
matches LSP line definition pending NSH check. imara-diff = §2.3. No `str_indices` direct
pin (ropey re-exports what scode needs; pin only if the spike proves a gap).

### 5.2 `scode-syntax` and `scode-search`

```toml
# crates/scode-syntax/Cargo.toml
[dependencies]
scode-proto = { path = "../scode-proto" }
tree-sitter = { version = "=0.28.0", default-features = false, features = ["std"] } # MIT
tree-sitter-highlight = { version = "=0.28.0" } # MIT
```

Risks to close at scaffold: workspace rust-version 1.92 (toolchain floor); confirm the
`std` feature selection builds the C library via `cc` on all three desktop targets;
grammar crates (e.g. tree-sitter-rust) pinned per-pack with ABI assert 13..=15 (§3.1).
Do not enable `wasm`/`js-loader` features (desktop binary; ADR-0009).

```toml
# crates/scode-search/Cargo.toml
[dependencies]
scode-doc = { path = "../scode-doc" }
scode-syntax = { path = "../scode-syntax" }
scode-index = { path = "../scode-index" }
nucleo-matcher = { version = "=0.3.1" } # MPL-2.0; default features (normalization, casefold, segmentation)
# nucleo = { version = "=0.5.0" } # MPL-2.0; ONLY if a streaming picker needs the worker API (§4)
```

`nucleo-matcher` default features pull `unicode-segmentation` (matcher Cargo.toml) —
intended (grapheme-correct highlight indices per nucleo README). `scode-index` itself gets
**no** new direct fuzzy dep: frizbee arrives transitively via fff-search (ADR-0010).

### 5.3 Avoid list (v1)

| Crate / source | Verdict | Reason (one line) |
|---|---|---|
| `crop` | Defer; benchmark-gated replacement for ropey only | Byte-primary + optional UTF-16; vendor editing wins don't target mirror workloads (§1.2) |
| `xi-rope` | Avoid | Discontinued (`references/xi-editor/README.md:3`); learn Metric trait only |
| `similar` (direct) | Avoid in v1; dev-oracle only | Second diff engine; tree-sitter pins 2.7.0 vs clone 3.3.0 major split (§2.1) |
| `tree-house` / `tree-house-bindings` | Avoid in v1; P2 spike | Dynamic loading conflicts ADR-0007; source unaudited here (§3.1) |
| `rowan` | Avoid | Hand-written CSTs only; no tree-sitter path (§3.2) |
| `nucleo` (worker) in v1 | Defer | Only nucleo-matcher justified (§4); add worker when a streaming picker exists |
| `neo_frizbee` (direct) | Avoid | License unverified in clone; fff already wraps it (§4) |
| `tree-sitter-loader`, `tree-sitter-cli`, `tree-sitter-generate` in runtime binary | Avoid | Build-time tooling; statically linked packs need none of them |
| Any second rope/diff/fuzzy engine | Avoid | One engine per job; `cargo-deny` duplicate-major rule (project-structure §3) |

## 6. Benchmark evidence and reproduction (nothing run)

All figures vendor-reported unless stated. Reproduction commands are for the M1 spike;
run them on reference hardware with the project fixture sizes, never debug builds.

| Repo | Evidence present in clone | Reproduce command (spike) |
|---|---|---|
| ropey | Criterion benches `create/insert/remove/hash/queries/iterators` (`references/ropey/Cargo.toml` `[[bench]]` tables, criterion 0.8.2 html_reports); fixtures `tiny/small/medium/large.txt` in `benches/`; README insert-rate/memory claims (`README.md:111`) **[vendor]** | `cargo bench --manifest-path references/ropey/Cargo.toml --bench insert` (repeat per bench) |
| crop | Criterion benches `creation/editing/iterators/slicing/metric_conversion` (+ feature-gated `graphemes`, `serde`) (`references/crop/Cargo.toml`); `BENCHMARKS.md` method: 2018 MacBook i7, external `rope_benches` harness, tiny→1.5 MB texts **[vendor]** | `cargo bench --manifest-path references/crop/Cargo.toml --bench editing` (mirror-workload subset only) |
| imara-diff | No runnable bench target in clone (`benches_old/` + `plt.py` only); results are plots `plots/{linux,rust,vscode,helix}_{comparison,speedup}.svg`; method: line diffs over git-history file pairs, complexity-banded runtimes (README:45) **[vendor]** | None ready — spike must build a harness: fixed commit-pair fixtures, `Diff::compute(Histogram)` vs `similar` oracle, report per-size p50/p95 |
| similar | Criterion `diffs` + tracking-allocator `allocations` benches with run instructions (`references/similar/benches/README.md`: `cargo bench --bench diffs`) | `cargo bench --manifest-path references/similar/Cargo.toml --bench diffs` (oracle/dev use only) |
| nucleo | Bench crate `bench/src/main.rs` requiring `BENCHMARK_DIR`; README kernel-tree table means/samples (`references/nucleo/README.md:28`) **[vendor]** | `BENCHMARK_DIR=<linux-tree> cargo run --manifest-path references/nucleo/Cargo.toml -p benches --release` |
| tree-sitter | No bench target in audited manifests (core/highlight Cargo.tomls have none); highlight correctness via its test corpus under `crates/highlight/` | None — scode spike writes its own: parse+highlight 1k-line fixture, incremental edit reparse (PRD 050 budgets) |
| xi-rope | `rust/rope/benches/` present in clone (not inspected/run) | Not applicable (discontinued; no decision depends on it) |
| vscode-textbuffer | Jest test suite only (`package.json` scripts: `tsc` build + `jest`); no perf bench found | `npm test` in clone (correctness reference for piece-table semantics only) |
| rowan | No bench targets in `Cargo.toml`; test-backed via rust-analyzer downstream (README) | None (learn-only) |
| helix (usage) | Criterion workspace dep; feature-gated `word_index` bench in helix-view (`references/helix/helix-view/Cargo.toml` `bench` feature) | Not run — Helix numbers don't transfer to NSH widget workloads |

Spike acceptance (feeds §7): ropey mirror refresh + imara line diff at 256 KB and 1 MB
fixtures within PRD 100 engine-thread budgets; tree-sitter-highlight 1k-line budget per
PRD 050; nucleo-matcher vs fff-path ranking sanity on a fixed symbol-list fixture.
Until measured, all vendor figures above stay out of budgets (project honesty rule).

## 7. ADR / PRD changes — exact proposed text (not applied)

### 7.1 New ADR-0011 (text content, ready to file)

```markdown
# ADR-0011 — Rust cores: ropey mirror, imara-diff, static tree-sitter, nucleo-matcher palette

- Status: Proposed
- Date: 2026-12-14
- Deciders: lead, perf owner, syntax owner

## Context
NSH owns the Editor buffer (ADR-0001); scode-doc mirrors it for diff, line index, UTF-16
conversion and snapshots until the ADR-0002 delta patch lands. Audit: research/rust-core-audit.md.

## Decision
- scode-doc depends on ropey =1.6.1 (default-features = false, features = ["simd", "cr_lines"], MIT)
  for the mirror and imara-diff =0.2.0 (Apache-2.0) for diffing: Histogram over ropey lines,
  Myers character refine inside hunks only, skipping pure insertions/removals and large hunks
  (Helix compare_ropes shape). Interim diff stays capped at 256 KB per ADR-0002.
- scode-syntax depends on tree-sitter =0.28.0 and tree-sitter-highlight =0.28.0 (MIT) with
  statically linked grammars per ADR-0007. Every bundled grammar must report tree-sitter ABI
  13..=15; CI asserts LANGUAGE_VERSION/MIN_COMPATIBLE_LANGUAGE_VERSION from the tree-sitter crate.
  tree-house dynamic loading is deferred to a P2 spike behind an internal Syntax trait.
- Quick open stays fff/neo_frizbee via scode-index (ADR-0010). scode-search adds
  nucleo-matcher =0.3.1 (MPL-2.0) for non-file fuzzy lists (palette, symbols) only;
  high-level nucleo =0.5.0 only when a streaming picker needs it. similar, crop, xi-rope,
  rowan, direct neo_frizbee: not dependencies in v1 (similar allowed as dev-dependency oracle).

## Consequences
- One rope (ropey, same as NSH/Helix), one diff engine (imara-diff, same as nsh-base/Helix),
  one file fuzzy engine (fff), one palette fuzzy engine (nucleo-matcher).
- tree-sitter 0.28.0 requires rust 1.92; toolchain floor must be confirmed at scaffold.
- Revisit triggers: upstream delta lands (drop interim diff), ropey mirror misses PRD 100
  budgets in the M1 spike (evaluate crop as replacement, never alongside), P2 grammar loading.
```

### 7.2 ADR-0002 amendment (append paragraph)

```markdown
Interim diff implementation (until the delta patch lands): ropey mirror in scode-doc,
imara-diff =0.2.0 Histogram line diff with Myers character refine inside bounded hunks
(ADR-0011). The 256 KB cap and full-sync above it are unchanged.
```

### 7.3 ADR-0007 amendment (append bullet)

```markdown
- Bundled grammars must have tree-sitter ABI in 13..=15 (tree-sitter 0.28.0:
  TREE_SITTER_LANGUAGE_VERSION 15, MIN_COMPATIBLE 13); CI check on every pack. Dynamic
  loading via tree-house-style loaders is P2 only (ADR-0011).
```

### 7.4 ADR-0010 clarification (append bullet)

```markdown
- frizbee (neo_frizbee 0.13.3) is transitive via fff-search only; scode-index takes no
  direct fuzzy dependency. Non-file fuzzy (palette/symbols) lives in scode-search via
  nucleo-matcher =0.3.1 (ADR-0011).
```

### 7.5 PRD 030 crate-table replacement rows

```markdown
| `scode-doc` | Shadow document of the Editor (ropey mirror), diff (imara-diff), revision stream, line index, UTF-16 conversion, save snapshot | proto, ropey, imara-diff | tree-sitter, LSP, I/O, nsh |
| `scode-syntax` | tree-sitter 0.28.0 grammar host (static packs, ABI 13..=15), tree-sitter-highlight, fold data | proto, tree-sitter, tree-sitter-highlight | LSP, UI, disk (loaders injected), doc |
| `scode-search` | Workspace text search (fff-search grep engine), ast-grep structural engine, nucleo-matcher palette fuzzy, result streaming | doc, syntax, index, proto, nucleo-matcher | UI |
```

### 7.6 PRD 050 clarification (append sentence to the highlighter section)

```markdown
v1 highlighting uses tree-sitter-highlight directly behind scode-syntax's internal Syntax
trait; tree-house (Helix's dynamic-loading wrapper) is a P2 spike candidate, not a v1
dependency (ADR-0011).
```

## 8. Sources index (clones audited; HEAD at audit time)

| Clone | HEAD | Key files read |
|---|---|---|
| `references/ropey` | 1992665 | `Cargo.toml`, `README.md`, `src/rope.rs`, `src/tree/mod.rs`, `src/lib.rs` |
| `references/crop` | 291ebca | `Cargo.toml`, `README.md`, `BENCHMARKS.md`, `src/lib.rs`, `src/rope/rope.rs`, `src/rope/gap_buffer.rs`, `src/rope/metrics.rs` |
| `references/xi-editor` | a2dea30 | `README.md`, `rust/rope/Cargo.toml`, `rust/rope/src/rope.rs`, `rust/rope/src/tree.rs` |
| `references/helix` | ffcec2e | `Cargo.toml`, `Cargo.lock` (tree-house/imara/nucleo/ropey pins), `helix-core/Cargo.toml`, `helix-core/src/lib.rs`, `diff.rs`, `fuzzy.rs`, `syntax.rs` |
| `references/nucleo` | 8c16d47 | `Cargo.toml`, `matcher/Cargo.toml`, `README.md`, `src/lib.rs`, `matcher/src/lib.rs`, `bench/src/main.rs` |
| `references/tree-sitter` | e41f74b | `Cargo.toml`, `lib/Cargo.toml`, `lib/include/tree_sitter/api.h`, `lib/binding_rust/lib.rs`, `crates/highlight/*` |
| `references/rowan` | e3640be | `Cargo.toml`, `README.md`, `src/lib.rs`, `src/api.rs` |
| `references/imara-diff` | f02e46a | `Cargo.toml`, `README.md`, `src/lib.rs` |
| `references/similar` | f30cd3d | `Cargo.toml`, `README.md`, `src/lib.rs`, `src/types.rs`, `src/text/mod.rs`, `src/deadline_support.rs`, `benches/README.md` |
| `references/vscode-textbuffer` | 3bf3b90 | `package.json`, `README.md`, `src/pieceTreeBase.ts`, `src/pieceTreeBuilder.ts` |
| `references/fff` (frizbee context) | per `research/fff-integration.md` | `Cargo.toml:42`, `Cargo.lock:2674`, `crates/fff-core/src/score.rs:13` |

Open verifications for the M1 spike (not blockers for ADR-0011): NSH Editor ropey feature
set (line-break definition must match mirror); tree-sitter 0.28.0 toolchain floor (rust
1.92) vs scode pinned toolchain; neo_frizbee license text (only if a direct dep is ever
proposed); tree-house source audit (only if the P2 spike triggers); ropey-vs-crop mirror
benchmarks at 256 KB / 1 MB / 10 MB fixtures.