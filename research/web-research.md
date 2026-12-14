# Web research — Track B: external research for scode

- Status: research draft; **not** an approved PRD and not a specification. Inputs to `docs/prd/` decisions, to be verified locally before
  adoption.
- Owner: unassigned (research worker)
- Last updated: 2026-12-14
- Depends on: `research/briefs/B-web-research.md`; repo guide `AGENTS.md`
- Sources accessed: 2026-12-14 (web search + direct fetch of primary pages)
- Evidence labels used throughout:
  - **measured** = the cited source reports a measurement with at least a partial method.
  - **claimed** = the cited source asserts a design fact, design rationale, or a number reproduced second-hand, without a reproducible method
  on that page.
  - **proposed** = a recommendation/budget in §4 of this file. Proposed numbers are targets to validate, not sourced measurements. Do not cite
  them as findings.
- Conflict rule (from brief): conflicting numbers are reported side by side, never averaged.

## How to read the numbers table (§2)

- "Conditions" reproduces whatever the source disclosed. `not disclosed` means the page did not state the machine, build flags, repetitions,
  or statistic.
- A number copied from a search-result snippet is marked `snippet-only` and given low weight; numbers in §2 are preferentially from direct
  reads listed in §6.
- Absolute milliseconds from 2018–2023 sources are flagged **stale** in §1: the *ratios/architecture* may still instruct, the absolute
  values must not be budgeted against 2026 hardware without re-measuring.

---

## 1. Findings by topic

### 1. Text buffer data structures: rope vs piece table vs gap buffer

#### 1.1 The old VS Code line array and why it was replaced

- A 35 MB file with 13.7 million lines used ~600 MB in the old line-array model: each `ModelLine` object cost ~40–60 bytes, i.e. roughly 20×
  the initial file size, and one user failed to open such a file at all. **measured** (as reported, 2018). Source:
  https://code.visualstudio.com/blogs/2018/03/23/text-buffer-reimplementation#previous-text-buffer-data-structure
- Opening a file was also slowed by splitting the whole content into one string object per line before any editing could start. **measured**
  (as reported, 2018; chart values are images, not tabulated on the page — this file does not invent them). Source:
  https://code.visualstudio.com/blogs/2018/03/23/text-buffer-reimplementation#previous-text-buffer-data-structure
- VS Code considered a C++ text buffer and rejected it: memory would improve, but the very high call frequency meant JS↔native round-trips
  (loss of V8 inlining) ate the gain. **claimed** (engineering retrospective, 2018; stale for Rust, see §3). Source:
  https://code.visualstudio.com/blogs/2018/03/23/text-buffer-reimplementation#why-not-native

#### 1.2 VS Code piece tree (piece table + red-black tree, line-optimised)

- The shipped design is a multiple-buffer piece table under a red-black tree ("piece tree"): nodes reference immutable original/append-only
  buffers and share cached line-break offsets instead of copying them on split, which avoids array copying on node splits. **claimed**
  (primary design post). Source: https://code.visualstudio.com/blogs/2018/03/23/text-buffer-reimplementation#piece-tree
- Benchmark inputs were: `checker.ts` 1.46 MB / 26k lines; `sqlite.c` 4.31 MB / 128k lines; a 14 MB / 552k-line dictionary; a 54 MB /
  3M-line heap snapshot; and a synthetic 184 MB / 3M-line file. **measured** (as reported, 2018; **stale** absolutes). Source:
  https://code.visualstudio.com/blogs/2018/03/23/text-buffer-reimplementation#Preparations
- Piece tree memory right after load was "very close to the original file size" and finding/caching line breaks was much faster than
  splitting into strings; the line array won only for very small files / random edits in small files. **measured** (as reported, 2018;
  charts are images — no exact chart numbers are quoted here). Source:
  https://code.visualstudio.com/blogs/2018/03/23/text-buffer-reimplementation#1-memory-usage
- Editing workload: 1000 random edits or 1000 sequential inserts. The line array "starts to choke" at 100k+ lines; piece-tree edit cost
  stayed flat because an edit is a string append plus a few tree operations. **measured** (as reported, 2018). Source:
  https://code.visualstudio.com/blogs/2018/03/23/text-buffer-reimplementation#3-editing
- The hottest method in production was `getLineContent`, not insert/delete/search: after 1000s of edits a large file has 1000s–10k nodes,
  line lookup is O(log N) in nodes vs the line array's O(1), and viewport rendering/tokenisation takes tens of milliseconds of which
  `getLineContent` is <1%. A periodic normalisation/rebuild step was left as future work. **measured** (as reported, 2018). Source:
  https://code.visualstudio.com/blogs/2018/03/23/text-buffer-reimplementation#4-reading
- GC pressure mattered in JS: callers fetched a whole line string just to read one char code, then discarded it. **claimed** (2018
  JS-specific; the Rust analogue is allocation/fragmentation pressure, not GC — see §3 disagreement D2). Source:
  https://code.visualstudio.com/blogs/2018/03/23/text-buffer-reimplementation#conclusion-and-gotchas
- CRLF/mixed line endings split across nodes were a recurring correctness/perf trap on every modification. **claimed** (primary
  post-mortem). Source: https://code.visualstudio.com/blogs/2018/03/23/text-buffer-reimplementation#conclusion-and-gotchas

#### 1.3 Gap buffer vs ropes — direct Rust comparison (2023)

- Resizing a 1 GiB gap buffer took "a little over 100ms"; moving the gap 1 GiB took 22ms. Both are O(n) with linear growth; authors note
  this is imperceptible-to-perceptible and that giant files are usually logs/generated output rarely edited. **measured** (as reported;
  machine/build not disclosed on the page; GB = 2^30 per author footnote). Source:
  https://coredumped.dev/2023/08/09/text-showdown-gap-buffers-vs-ropes#resize
- Memory on open: Jumprope (skip-list rope) "almost doubling" the memory of a 1 GB file; Crop/Ropey much closer to input size in the ideal
  balanced/filled case. **measured** (as reported, chart-based; exact percentages are in charts, not text). Source:
  https://coredumped.dev/2023/08/09/text-showdown-gap-buffers-vs-ropes#memory-overhead
- After scattered edits (search-replace, multiple cursors) every rope's overhead rose sharply — even Crop, lowest when ideal, "jumped almost
  20x" in the author's chart — while the gap buffer barely moved because it is always in its ideal layout. **measured** (as reported,
  chart-based, 2023). Source: https://coredumped.dev/2023/08/09/text-showdown-gap-buffers-vs-ropes#edit-overhead
- Author's conclusion: gap buffers are better for searching and memory and for localised editing; ropes are better for non-local editing
  patterns. Their gap buffer also kept a metric tree (chars/lines/UTF-16) so position lookup was O(log n) — only gap *movement* stayed
  O(distance). **claimed** (author synthesis of their benchmarks). Source:
  https://coredumped.dev/2023/08/09/text-showdown-gap-buffers-vs-ropes#conclusion (exact conclusion heading slug as rendered may differ;
  article: "Text showdown")
- Search is the rope weak spot in that study: regex operates on slices, so the then-best approach was copying chunks into one allocation;
  the author added (2024-04-01 update) that `regex-cursor` streaming now exists and is used in Helix. **claimed** (blog + update). Source:
  https://coredumped.dev/2023/08/09/text-showdown-gap-buffers-vs-ropes#searching
- Competitors benchmarked: Ropey, Crop, Jumprope (skip list). **claimed** (method statement). Source:
  https://coredumped.dev/2023/08/09/text-showdown-gap-buffers-vs-ropes#design

#### 1.4 Zed rope = SumTree of 128-byte chunks; point-translation optimisation

- Zed's rope is a SumTree (B-tree with subtree summaries) of chunks; the April 2024 post shows `struct Chunk(ArrayString<{2 *
  CHUNK_BASE}>)`, while the November 2024 optimisation post describes `Chunk(ArrayString<128>)` — treat chunk size as changed between
  versions, not as a contradiction to average (see D6). **claimed** (primary blog). Sources:
  https://zed.dev/blog/zed-decoded-rope-sumtree#its-not-a-rope-its-a-sumtree ;
  https://zed.dev/blog/zed-decoded-rope-optimizations-part-1#speeding-up-point-translation
- Why a rope at all in Zed: worst-case-solid O(log N) behaviour, safe concurrent snapshots for async save/backup/multi-user work — not peak
  local-typing speed. **claimed** (design rationale). Source: https://zed.dev/blog/zed-decoded-rope-sumtree#why-use-a-rope-in-zed
- The Ropey author (quoted by Zed): ropes are a "jack of all trades", always solidly O(log N); gap buffers leave performance on the table
  *better* for purely localised editing (even huge documents) but degrade poorly with unfavourable patterns. **claimed** (expert quote, via
  Zed blog linking emacs-ng#378). Source: https://zed.dev/blog/zed-decoded-rope-sumtree#why-use-a-rope-in-zed
- Point translation (`point_to_offset`/`offset_to_point`) was reported up to 70% faster, throughput +250%, after indexing
  newline/tab/char-width bits in `u128` masks per 128-byte chunk instead of scanning 128 chars. **measured** (PR description as reported).
  Source: https://zed.dev/blog/zed-decoded-rope-optimizations-part-1
- Micro-benchmark in that post: loop version `[56.914ns, 57.001ns, 57.096ns]` vs mask version `[1.0478ns, 1.0501ns, 1.0529ns]` (~57×) for
  the isolated kernel; authors explicitly warn production gains are far smaller. **measured** (micro-benchmark; conditions = the snippet
  itself, machine not disclosed in the extracted section). Source:
  https://zed.dev/blog/zed-decoded-rope-optimizations-part-1#the-optimization
- The chunk now carries `chars: u128, chars_utf16: u128, newlines: u128` bit-indexes — i.e. O(1)-ish per-chunk summaries for
  UTF-8/UTF-16/line counting. **claimed** (code shown). Source:
  https://zed.dev/blog/zed-decoded-rope-optimizations-part-1#indexing-newlines-in-a-u8

#### 1.5 xi-rope / Ropey API facts that affect scode's buffer crate

- xi-editor's retrospective: rope chosen for excellent worst-case behaviour; piece tables "degrade over time" in the author's experience; a
  contiguous string is probably best if documents are known to stay under ~1 MB; rope complexity is contained behind a string-like
  interface. **claimed** (expert retrospective, 2020; **stale** as a blanket rule — see D1/D2). Source:
  https://raphlinus.github.io/xi/2020/06/27/xi-retrospective.html#the-rope
- xi rope summarises/monoid-updates only changed nodes: recompute on the edit path bubbling to the root, "microseconds worst case per user
  action" in the author's estimate for line-index maintenance. **claimed** (design post, 2017; **stale**). Source:
  https://xi-editor.io/docs/rope_science_01.html
- xi's minimal-invalidation work propagated explicit deltas through rendering with a run-length "line cache shadow" so only changed lines
  re-render. **claimed** (2017 design). Source: https://xi-editor.io/xi-editor/docs/rope_science_12.html
- Ropey indexes by Unicode scalar (`char`), which prevents invalid UTF-8 by construction but differs from byte-offset APIs; it exposes
  low-level chunk iterators (`chunk_at_byte`, `Chunks`) and a linear-time `RopeBuilder` (vs repeated end-inserts). **claimed** (crate docs,
  current). Sources: https://docs.rs/ropey/latest/ropey/struct.Rope.html ; https://docs.rs/ropey/latest/ropey/struct.RopeBuilder.html
- xi-rope leaves are typically 511–1024 bytes per docs.rs (`lines_raw`/chunk iterators), an order of magnitude larger than Zed's 128-byte
  chunks — chunk size is a tuning knob trading tree depth/node overhead against per-chunk scan cost. **claimed** (docs). Source:
  https://docs.rs/lapce-xi-rope/latest/lapce_xi_rope/rope/type.Rope.html#method.lines_raw

#### 1.6 Editing traces (the workload dataset to benchmark against)

- `josephg/editing-traces` holds real sequential traces (single-user typing) plus linearised concurrent traces; purpose stated: a standard
  benchmark for rope libraries and OT/CRDT implementations. **claimed** (repo README, primary). Source:
  https://github.com/josephg/editing-traces
- Format: `startContent` (always empty) + transactions of patches `[position, numDeleted, inserted]`; position/delete counts are in Unicode
  codepoints; multi-patch transactions are in descending position order so patches apply independently; result must equal `endContent`.
  **claimed** (format spec). Source: https://raw.githubusercontent.com/josephg/editing-traces/master/sequential_traces/README.md
- The Eg-walker paper (EuroSys 2025) collected traces because "there is no established benchmark for collaborative text editing"; sequential
  S1 = LaTeX source, S2 ≈8,800-word blog post, S3 = the paper itself; traces are duplicated to comparable sizes for CRDT benchmarks.
  **measured** (paper method statement). Sources: https://dl.acm.org/doi/10.1145/3689031.3696076 (PDF via search result);
  https://github.com/josephg/egwalker-paper
- Benchmark implication for scode: synthetic random-edit benchmarks (VS Code-style 1000 random edits) and real traces stress different
  things (locality, burst deletes, undo). Both are needed; neither alone decides rope-vs-gap (see §4).

### 2. Incremental parsing: tree-sitter costs, queries, highlighting, Rust rewrite

#### 2.1 Baseline parse speed and incremental-update claims

- `tree-sitter-rust` README: a 2,157-line file (`examples/ast.rs`) parsed in 6.48ms (9,908 bytes/ms) vs rustc's own parser at 2ms for
  `parse_crate` (+5MB RSS, 55→60MB); i.e. tree-sitter-rust ≈2–3× slower than rustc's hand-written parser on first parse. **measured** (as
  reported in README; machine not disclosed; **stale** absolutes). Source: https://github.com/tree-sitter/tree-sitter-rust#features
- Same README: after an edit, tree-sitter "can generally update the previous existing syntax tree … in less than a millisecond" via
  incremental parsing. **claimed** (no per-edit distribution given; treat as a design claim to re-measure). Source:
  https://github.com/tree-sitter/tree-sitter-rust#features

#### 2.2 The ast-grep Rust rewrite of tree-sitter's C core (2026 series)

- Premise: after several iterations the Rust core was ~30% ahead of C on a parser-only, seven-language gate, yet ast-grep end-to-end on a
  real TypeScript repo was *slower* — the gate measured parse-only with one reused parser and stopped at tree return, ignoring parser
  construction, per-parse arena setup/teardown across thousands of files, and tree traversal. **measured** (as reported; the authors
  disclose "I directed the experiments and ChatGPT wrote the code", single-project study). Source:
  https://ast-grep.github.io/blog/tree-sitter-end-to-end#thirty-percent-faster-slower-where-it-mattered
- Retained final numbers (kept separate by scope, explicitly non-additive): parser throughput **+29.74%** vs C (equal weight/language), tree
  traversal **+10.16%** vs C, one-worker opencode outline **22.2% less user CPU, 21.6% less wall time, +7.91 MiB peak RSS**, byte-identical
  output. **measured** (as reported, 2026 series). Source:
  https://ast-grep.github.io/blog/tree-sitter-end-to-end#today-the-retained-results-keep-those-scopes-separate
- Headline table in Part 1 rounds differently (throughput 129.74 vs 100, RSS 8.42–25.70 vs 8.48–21.41 MiB; traversal RSS 22.20 vs 20.38 MiB;
  complete run user CPU 0.960s vs 1.233s, RSS 34.43 vs 26.52 MiB) and warns the memory torture corpus (TypeScript compiler test-baseline
  tree) peaked at 91.2 MiB after fixes, having earlier exceeded 1 GiB. **measured** (as reported). Report both scopes; do not merge into one
  "% faster". Source: https://ast-grep.github.io/blog/tree-sitter-rust-rewrite
- The rewrite is *not* a drop-in editor runtime: native WASM-compiled grammar loading and incremental old-tree reuse were removed; it
  targets batch snapshot analysis. **claimed** (scope statement). Consequence for scode: editor incremental parsing cannot be assumed from
  this rewrite's headline numbers. Source: https://ast-grep.github.io/blog/tree-sitter-rust-rewrite
- GLR/arena audit over 40 fixture files: 1,139,623 logical stack nodes, 98.898% with a single predecessor, ~127.4MB of unused inline
  link-slot writes; one change set gave per-language gains (C++ +2.04% … TypeScript +15.72%, geometric mean +9.01%). **measured** (as
  reported, instrumented corpus). Source: https://astgrep.com/blog/tree-sitter-glr-arena
- Lesson carried to §4: benchmark parse + parser-create + traverse + highlight as one lifecycle; a phase-only gate misled even a careful
  team. **claimed** (method lesson).

#### 2.3 Grammar loading, serialisation, and export costs (conflicting reports)

- tree-sitter-language-pack (Rust) documents a process-wide `PARSE_LOCK`: only 2 of 426 grammars (`jsonnet`, `properties`, direct read
  2026-12-14) actually require serialisation due to global-state external scanners, but the lock is global because it is taken before the
  grammar is known; minimal-config `process()` reached only **0.69× at 8 threads** (slower than single-threaded) while full-analysis reached
  **5.11× at 8 threads**. **measured** (as reported Criterion suite; fixtures ~11/97/723 lines × Python/TypeScript/Rust/Go). An earlier
  search snippet said "372 grammars" — version drift; the direct read (426) is used here (see D5). Source:
  https://docs.tree-sitter-language-pack.xberg.io/guides/performance#parsing-is-serialized-process-wide
- Mesquite (pure-Rust tree-sitter 0.25.10 port, 58 grammars) docs.rs claims geometric-mean parse ratio **0.71 (GCC 13.4) / 0.72 (Clang
  21.1)** vs C (below 1 = faster), and that "a grammar's first use takes at most 0.1ms". **claimed** (vendor docs for v0.2.0, 2026-11-11).
  Source: https://docs.rs/crate/mesquite_language/latest
- A DeepWiki summary of Mesquite's `docs/speed.md` instead reports median first-use decode **19ms** (range 0.1ms `json` … 619ms `verilog`),
  C static-link startup <0.2ms, multi-grammar peak 224MB vs C 45MB (single-grammar comparable: 3.5 vs 4.0MB), and append-reparse examples
  (Python 200KB: C 10.1ms vs port 12.5ms; JSON 200KB: 1.5 vs 2.3ms). **claimed** (secondary wiki of vendor docs; version may predate v0.2.0
  table). Report both; do **not** average (see D3). Must be re-measured locally if Mesquite is ever a candidate. Source:
  https://deepwiki.com/mesa-hills-research/mesquite/1.3-performance-characteristics
- Grammar binary size measured in an independent Rust integration (x86_64 Linux, release, stripped): core+3 grammars 2.4MB; core+10 grammars
  11MB (target dir 129MB, ~12s wall / 39s CPU build); ast-grep 0.45.0 CLI (25+ grammars) 49MB. **measured** (as reported in a GitHub issue
  investigation, 2026-dated issue; single machine). Source: https://github.com/RandomCodeSpace/siloscan/issues/4 (`snippet+direct` — numbers
  were in the search extract; re-verify before budgeting)

#### 2.4 Queries and highlight invalidation in editors

- Upstream PR #2085 (2023) sped up *range-restricted* queries (the screenful-highlight case) by walking hidden nodes and pruning subtrees
  outside the range, with a caveat: non-rooted patterns can still force descent outside the range. **measured** (PR motivation +
  screenshots; no headline ms in extract). **claimed** for the caveat. Source: https://github.com/tree-sitter/tree-sitter/pull/2085
- Discussion #1976 (2022): `Query` had no cross-edit cache and always traversed the full tree, causing editor slowdowns (Helix,
  nvim-treesitter) — range restriction alone did not fix it. **claimed** (maintainer-tracked issue; partially addressed since). Source:
  https://github.com/tree-sitter/tree-sitter/discussions/1976
- Helix switched its highlighter to `tree-house` (PR #12972, 2025): author reports a "slight performance boost (5–10%)" in their
  benchmarking, main gains correctness + C core v0.22→v0.25; Helix 25.07 notes injection layers are re-parsed only when changed.
  **measured** (as reported, no method detail in extract) / **claimed** (release notes). Sources:
  https://github.com/helix-editor/helix/pull/12972 ; https://helix-editor.com/news/release-25-07-highlights
- Neovim made injection parsing incremental (PR #24647, 2023: parse only injections in the redrawn range) and later bounded the
  `has-ancestor?` predicate search to 15 steps for the highlighter (PR #27783, 2024; limit described as arbitrary but effective).
  **claimed** (perf PRs; no retained headline timings in extracts). Sources: https://github.com/neovim/neovim/pull/24647 ;
  https://github.com/neovim/neovim/pull/27783
- External scanners are hand-written C for context-sensitive tokens (Python indent, heredocs, …) — they are the reason some grammars carry
  global state and cannot be freely parallelised (see §2.3 lock). **claimed** (upstream docs). Source:
  https://tree-sitter.github.io/tree-sitter/creating-parsers/4-external-scanners.html
- Text predicates (`#eq?`, `#match?`) are auto-evaluated by `QueryCursor::matches` when source is supplied (verified empirically on
  tree-sitter 0.26.11 in the siloscan issue); custom predicates surface via `Query::general_predicates`. **measured** (as reported,
  single-machine verification). Source: https://github.com/RandomCodeSpace/siloscan/issues/4

### 3. LSP client engineering

#### 3.1 Protocol facts (normative)

- Client support for `didOpen`/`didChange`/`didClose` is mandatory and cannot be opted out of; servers implement all three or none; this
  includes *both* full and incremental sync in `didChange`. **claimed** (LSP 3.18 specification, normative). Source:
  https://microsoft.github.io/language-server-protocol/specifications/lsp/3.18/specification/#textDocument_synchronization
- `VersionedTextDocumentIdentifier.version` must increase after each change (including undo/redo) but "doesn't need to be consecutive".
  **claimed** (spec). Source:
  https://microsoft.github.io/language-server-protocol/specifications/lsp/3.18/specification/#versionedTextDocumentIdentifier
- Base protocol framing is `Content-Length` headers + JSON-RPC bodies; cancellation is `$/cancelRequest` with error code `-32800`
  (RequestCancelled) in the spec's error model. **claimed** (spec sections). Sources:
  https://microsoft.github.io/language-server-protocol/specifications/lsp/3.18/specification/#baseProtocol ;
  https://microsoft.github.io/language-server-protocol/specifications/lsp/3.18/specification/#cancelRequest

#### 3.2 Sync pitfalls (the expensive bugs are correctness, not bandwidth)

- Version semantics drift across clients (increment by 1, by #changes, or by an internal counter), so client/server document state can
  silently diverge until an incremental change violates server state; upstream issue #1706 asks for stronger validation. **claimed**
  (protocol issue, 2023). Source: https://github.com/microsoft/language-server-protocol/issues/1706
- Worked payload example (blog, 2026): one-char insert at end of a 101-line Kotlin file produced a 3,759-byte `didChange` body in Full sync
  vs 236 bytes in Incremental (~15.9× smaller). **measured** (as reported, single file/keystroke; blog, low n — use the ratio as an
  order-of-magnitude illustration, not a budget). Source:
  https://namju.kim/en/posts/lsp-document-sync-utf16-position-encoding#full-vs-incremental-sync-payload-cost-and-trade-offs
- Same blog + spec position-encoding rules: positions are UTF-16 code units unless negotiated otherwise (`general.positionEncodings`);
  mismatched encodings corrupt incremental ranges silently. **claimed** (blog synthesising spec). Source:
  https://namju.kim/en/posts/lsp-document-sync-utf16-position-encoding
- VS Code's Go extension issue: DocumentSymbol/CodeLens requests fired on almost every keystroke, recomputing fast but returning incomplete
  results mid-error, causing Outline/CodeLens flicker. **claimed** (issue report, 2022, closed 2024). Source:
  https://github.com/microsoft/vscode/issues/161627
- vscode-languageserver-node issue #889: a server-initiated `RequestCancelled` was converted into a thrown `CancellationError` even when the
  client never cancelled — cancellation *semantics* (who cancelled, `ContentModified` handling) need explicit policy, not just forwarding.
  **claimed** (issue analysis). Source: https://github.com/microsoft/vscode-languageserver-node/issues/889

#### 3.3 Rust client/server stacks and multi-server routing

- `tower-lsp-server` defaults to Tokio but supports other runtimes via a `runtime-agnostic` feature (default-features off). **claimed**
  (crates.io/docs). Sources: https://crates.io/crates/tower-lsp-server ; https://github.com/tower-lsp-community/tower-lsp-server
- `tokio-lsp-client` claims full LSP 3.18 compliance incl. partial-result streaming and automatic request cancellation. **claimed** (crate
  docs; community-maintained, v0.0.1 — maturity is a risk factor, not a finding). Source:
  https://docs.rs/tokio-lsp-client/latest/tokio_lsp_client/
- A 2026 Rust-LSP engineering write-up argues for a virtual filesystem + source "generations": load project sources into memory, apply
  external edits on top, bump a generation per state change, and cancel in-flight queries invalidated by a newer generation — because
  filesystem + notifications race. **claimed** (blog, architecture). Source: https://rust-glancer.github.io/blog/why-lsp-is-hard
- Multi-server multiplexer projects (Emacs `lsp-mux`, Go `lspx`) implement per-method routing, fan-out/merge for diagnostics/completion/code
  actions, ID remapping and `$/cancelRequest` forwarding — evidence that merging/dedup/attribution is the hard part, not transport.
  **claimed** (project READMEs). Sources: https://github.com/LuciusChen/lsp-mux ; https://github.com/masterkeysrd/lspx
- VS Code itself runs each language server as a child process of the extension host via its language-client library
  (middleware/cancellation-token plumbing documented in issue #578). **claimed**. Source:
  https://github.com/microsoft/vscode-languageserver-node/issues/578

#### 3.4 Debounce/coalescing guidance distilled from the above

- No primary source in this pass published a canonical debounce milliseconds table; numbers quoted in editor configs are folklore.
  **claimed** (gap statement — absence of evidence in searched sources, not proof none exists).
- Evidence-based rules: cancel superseded requests for the same method+document (spec cancellation exists for this); coalesce `didChange`
  bursts but send versions strictly monotonically; treat `ContentModified`/stale-version replies as "retry with newest version", not as
  errors to surface. **proposed** (§4), grounded in §1.3.1–§1.3.2.

### 4. Extension isolation: out-of-process JS, WASM/WASI, capability sandboxing

#### 4.1 VS Code model (process isolation, shared host fate)

- Extensions run in a separate Node.js extension-host process: this isolates extensions from the UI process but *not from each other*; the
  host is single-threaded JS, so one busy extension blocks all others, VS Code monitors it and attaches a CPU profiler when it looks
  unresponsive; code *loading* (many small files) blocks the same way — hence bundling advice. **claimed** (primary wiki, edited
  2026-06-26). Source: https://github.com/microsoft/vscode/wiki/Explain-extension-causes-high-cpu-load
- Official Extension Host docs: hosts come in local (Node), web (WebWorker), and remote (Node) flavours; VS Code's stated goals are that
  extensions must not impact startup, slow UI operations, or modify UI, with lazy loading via activation events (e.g. Markdown extension
  loads on first Markdown file). **claimed** (primary docs). Source:
  https://code.visualstudio.com/api/advanced-topics/extension-host#stability-and-performance
- No primary VS Code source in this pass published extension-host IPC round-trip or cold-start milliseconds. **claimed** (evidence gap; do
  not budget from folklore).

#### 4.2 Zed model (WASM components in Wasmtime, WIT-defined host API)

- Zed extensions are Rust compiled to WebAssembly, run as Wasmtime *components*: `Component::from_binary` → `Store::new(engine, WasmState{
  build_wasi_ctx(manifest), … })` → `instantiate_async` → `call_init_extension`; host calls arrive over an unbounded mpsc channel; the
  extension's `extension.toml` manifest records the compiled-against Zed extension API version. **claimed** (primary blog walking the code,
  2024-10-21). Source: https://zed.dev/blog/zed-decoded-extensions#running-wasm-in-zed
- Current Zed docs: extensions target `wasm32-wasip2`; grammar extensions additionally compile Tree-sitter C parsers with wasi-sdk.
  **claimed** (primary docs). Source: https://zed.dev/docs/extensions/developing-extensions
- Lapce 0.4.x runs WASI plugins on wasmtime 14 inside its proxy (per a secondary architecture survey citing
  `lapce-proxy/src/plugin/wasi.rs`). **claimed** (secondary; verify against Lapce source before relying). Source:
  https://github.com/pyrlyn/kerf/blob/main/research.md
- A 2026 Zed discussion *proposes* (does not report measurements of) replacing Wasmtime Cranelift JIT with Wasmer LLVM AOT + precompiled
  caches, claiming in the proposal text "~30% memory with shared pages, 5–10% vs native, 12–22% faster than Wasmtime" — all
  **claimed/unverified proposal numbers**, listed here only so they are not mistaken for measurements later. Source:
  https://github.com/zed-industries/zed/discussions/60927

#### 4.3 Measured WASM↔host transfer costs (Extism) — and their limits

- Extism `reflect` Criterion benchmark (host→guest→host-fn→host round trip, payload copied through host virtual memory in 8-byte/1-byte
  kernel calls, 4 passes): 64KiB `[223.95µs, 224.45µs, 224.99µs]`, 640KiB `[2.0941ms, 2.0965ms, 2.0989ms]`, 6.25MiB `[21.936ms, 21.958ms,
  21.982ms]`; throughput ≈278–298 MiB/s on an M2 MacBook Pro. **measured** (vendor blog reporting Criterion; machine = author's M2). Source:
  https://dylibso.com/blog/how-does-extism-work
- Extism maintainers note plugin *instantiation* overhead is "pretty small" (M2 Pro `createPlugin` anecdote in issue discussion, numbers not
  captured in extract). **claimed** (issue comment, 2024). Source: https://github.com/extism/extism/issues/791
- Limits: `reflect` measures bulk copy throughput, not Zed's small structured WIT calls, not Wasmtime component compile time, and not VS
  Code IPC. No primary cold-start (compile+instantiate) milliseconds for Wasmtime components were found in this pass — **claimed** (gap).
  scode must measure: cold compile, cached compile, instantiate, first call, per-call for representative payloads (see §4).
- Fuel/resource limits: the bext docs example budgets Wasmtime fuel per hook (~1 fuel ≈ 1 WASM instruction; e.g. 500M fuel ≈ "~500ms"
  on_server_start) — vendor-doc approximations, **claimed**, useful only as "fuel must be calibrated per machine" evidence. Source:
  https://docs.bext.dev/plugins/wasm-plugins#fuel-budgets

#### 4.4 Bun-based extension hosts

- RSCode (VS Code 1.150 rebuilt in Rust on GPUI) runs "extensions unchanged in VS Code's own extension host, on Bun". **claimed** (project
  README; no host-latency numbers given). Source: https://raw.githubusercontent.com/rokartur/rscode/main/README.md
- Bun's own VS Code *debugger* extension docs warn the extension is buggy and recommend the web debugger — a reminder that "JS runtime X" ≠
  "supportable extension host". **claimed** (vendor docs). Source: https://bun.com/docs/guides/runtime/vscode-debugger
- No searched primary source published Bun-vs-Node extension-host IPC/cold-start deltas. **claimed** (evidence gap).

### 5. Rendering: GPU text, shaping, atlases, damage, IME

#### 5.1 Shaping engines and rasterisation ownership

- GPUI (Zed) lets the OS shape (CoreText on macOS etc.) so text matches native apps, caches shaped glyph runs per text+font pair, evicts
  pairs absent from the next frame, rasterises only glyph alpha, keeps up to 16 sub-pixel variants per glyph, and packs the atlas with
  `etagere`. Shaping is called out as expensive (Arabic/Devanagari worse). **claimed** (primary design post, 2023-03-07; no timing table).
  Source: https://zed.dev/blog/videogame#text-rendering
- HarfBuzz `hb-gpu` (current docs) takes the opposite rasterisation bet: glyph outlines are encoded on CPU into compact blobs (RGBA16I
  texels, 8 bytes each) and rasterised in the fragment shader (Slug algorithm) with *no intermediate bitmap atlas*; the Draw (monochrome
  coverage) path is "meaningfully faster" than Paint (COLR) on monochrome fonts. **claimed** (primary docs; no numbers). Source:
  https://harfbuzz.github.io/harfbuzz-hb-gpu.html
- COSMIC Text (pure Rust) shapes with HarfRust, discovers fonts with fontdb, rasterises with swash, and implements fallback/layout/BiDi
  itself. **claimed** (crate docs). Source: https://docs.rs/cosmic-text/latest/cosmic_text
- Warp (2022, terminal): glyph-level atlas chosen over line-level cache because terminal lines churn and glyphs repeat; monospaced grid + no
  kerning simplifies it — editor proportional/mixed shaping invalidates part of that simplification. **claimed** (blog; **stale** for
  editors with ligatures/BiDi — principle only). Source:
  https://www.warp.dev/blog/adventures-text-rendering-kerning-glyph-atlases#speeding-up-text-rendering-with-a-glyph-atlas

#### 5.2 Frame budget, caching, and damage

- At 120fps a frame gets 8.33ms for *everything* (state update + layout + framebuffer write); Atom/Electron missed frames via GC pauses and
  DOM relayout — the stated reason Zed built GPUI with per-primitive shaders. **claimed** (arithmetic + retrospective). Source:
  https://zed.dev/blog/videogame#gpui-rendering
- Damage/shaping discipline in GPUI: unchanged lines are not re-shaped; the text-font cache amortises shaping to changed text only.
  **claimed** (see §5.1).
- xi's minimal invalidation (2017) is the intellectual ancestor: explicit deltas + line-cache shadow, worst case "all lines invalid" in one
  run. **claimed**; **stale** as implementation guidance, current as a design pattern. Source:
  https://xi-editor.io/xi-editor/docs/rope_science_12.html
- Windows GPUI atlas bug (issue #56349, 2026): per-glyph `UpdateSubresource` uploads on DirectX caused large private-bytes growth; normal
  startup showed 1,321 glyph paints / 275 atlas misses / 275 tile insertions before the problem generalised. Lesson: batch atlas uploads per
  frame; never upload per glyph miss synchronously. **measured** (as reported in issue with VMMap/WPR attribution; Windows ARM64, GPUI
  0.2.2). Source: https://github.com/zed-industries/zed/issues/56349

#### 5.3 Skia Paragraph pitfalls

- Skia `Paragraph` is per-block, not per-document: feeding a whole 200KB document does full HarfBuzz shaping + ICU line-breaking + O(n)
  glyph/line memory on every rebuild; correct unit is one Paragraph per logical (hard-break) paragraph, cached by version. **claimed**
  (secondary design doc synthesising Skia behaviour). Source:
  https://github.com/gridaco/nothing/blob/main/docs/wg/feat-text-editing/impl-performance.md#paragraph-layout
- Long-word quadratic bug (IntelliJ/Skiko issue): a 400,000-char unbreakable word took ~10s to lay out at width 300 (≈4× per doubling), a
  1MB word ~60s, vs <80ms for the same text space-separated; upstream Skia fixed it ("keep line breaking of long words linear") and the
  issue requests a cherry-pick into skiko 0.158.0-alpha02. **measured** (as reported; version-pinned — **stale** after the fix, but the
  failure mode (minified/base64/URL lines) must be in scode's corpus). URL in §6. Source:
  https://youtrack-production.pub.aws.intellij.net/issue/CMP-11202

#### 5.4 IME

- Bevy's IME example requires OS font discovery (`system_font_discovery` feature) and warns CJK input renders as boxes/tofu without system
  CJK fonts — font fallback is part of IME, not an afterthought. **claimed** (engine example docs). Source:
  https://bevy.org/examples-webgpu/ui-user-interface/ime-support
- Windows IME guidance: composition/reading/candidate windows draw after the base control, on top, with caret-rect tracking — i.e. pre-edit
  composition text is a separate rendering state from committed buffer text. **claimed** (Microsoft Learn). Source:
  https://learn.microsoft.com/en-us/windows/win32/dxtecharts/using-an-input-method-editor-in-a-game#composition-window
- No primary source in this pass published IME composition→paint latency numbers. **claimed** (gap; scode must define composition handling +
  measure, §4).

### 6. Latency and startup budgets: published numbers and methodology

#### 6.1 RSCode vs VS Code vs Zed — controlled external measurement (2026-12-11)

- Method: release builds, default settings, VS Code 1.148.0 source tree (21,627 files, incl. `node_modules`) opened with one file; external
  harness `port/tools/bench`; median of 5 runs after 1 warm-up, apps alternating; Mac Studio, M1 Max (10 cores), 32GB, macOS 27.2.1; machine
  shared (1-min load 8.8–24.1 during runs — authors disclose times are slower than quiet-machine). Definitions: *window* = launch→first
  on-screen window; *ready* = launch→first 2s window under 10% of a core per 0.5s; memory = both footprint and RSS summed over the process
  tree every 250ms. **measured** (as reported; note RSCode project measuring itself — conflict of interest disclosed by provenance). Source:
  https://raw.githubusercontent.com/rokartur/rscode/main/port/results/benchmark.md
- Results (RSCode / VS Code 1.150.0 / Zed 1.32.0): window 0.83s / 1.10s / 1.07s; ready 1.94s / 12.57s / 2.71s; CPU-until-ready 1.32s / 9.99s
  / 3.23s; peak footprint 199 / 1153 / 326 MiB; peak RSS 339 / 1956 / 564 MiB; footprint at 90s 176 / 747 / 185 MiB; idle CPU 60–90s 0.0% /
  0.3% / 0.4% of a core; quit 0.14s / 0.98s / 0.35s. Extension-host footprint at 90s: RSCode 78 MiB vs VS Code 113 MiB (**measured**, same
  run). Source: https://raw.githubusercontent.com/rokartur/rscode/main/README.md#benchmark

#### 6.2 Zed first-frame startup — single-user hyperfine (2026 discussion)

- On MacBook Pro M2 Pro / 32GB / macOS 15.5, Zed v0.226.5, 7 extensions, timing `zed --foreground` → `[workspace] Rendered first frame` log
  line, hyperfine, 10 runs each: new window no warmup **258ms ±78ms** (210–475ms); workspace restore 273ms ±51ms (206–350ms); warm cache
  225ms ±18ms (197–244ms); clean config (no extensions) warm 221ms ±14ms (201–240ms). Intermittent 1–2s cold launches in daily use did *not*
  reproduce in the benchmark; author hypothesises update/DB-migration/Gatekeeper causes, unconfirmed. **measured** (as reported,
  n=10/scenario, single user). Source: https://github.com/zed-industries/zed/discussions/51187

#### 6.3 Keystroke→paint methodology claims

- Koi Editor (vendor): typing latency = keypress→visible updated frame; 60Hz frame is ~16.7ms, so "appear on next frame" is the target;
  benchmarks headline **p95** (plus median/p99/max) because averages hide occasional 80–100ms stalls. **claimed** (vendor methodology post;
  their p95 values were not in the extract — method only is cited). Source: https://koieditor.com/use-cases/zero-latency-typing
- cotty (terminal write-up, 2026): compositor-side measurement (virtual keyboard, first frame with changed pixels); calibration client floor
  0.54–0.57ms, fastest measured terminal 1.54ms, bare two-process skeleton 0.80ms — i.e. most of the floor is *not* the app. **measured**
  (as reported; terminal, headless compositor — transfer the methodology, not the absolutes, to an editor). Source:
  https://nowa.im/cotty/posts/where-a-keystroke-goes
- Peeknext (vendor): defines latency fingerprints (per-keystroke strips, ≤16.7ms = 1 frame at 60Hz) explicitly *not* as dropped-frame
  counts. **claimed** (methodology). Source: https://peeknext.com/benchmarks#typing-latency
- Derived budget arithmetic (not a measurement): 60Hz ⇒ 16.7ms/frame; 120Hz ⇒ 8.33ms/frame (GPUI post, §5.2). Any sub-budget for
  buffer+parse+shape+paint must fit inside this with OS/compositor latency on top — hence p95 keystroke→paint, not mean CPU time, is the
  acceptance metric (§4).

#### 6.4 What was *not* found / anecdotes excluded from §2

- VS Code GitHub issues reporting ~10–15s starts (e.g. #235945, #205261, 2024) are unactioned user anecdotes on unknown extension sets —
  **claimed** anecdotes, excluded from the numbers table; they evidence variance, not typical values. Sources:
  https://github.com/microsoft/vscode/issues/235945 ; https://github.com/microsoft/vscode/issues/205261
- Hyperlane's editor benchmark (2026) publishes a reproducible harness (deterministic TS repo, 2,500 modules/2,605 files, 5s tree sampling
  for 3 minutes, summed RSS macOS vs summed PSS Linux — explicitly "never compare across the two"). It is cited for method, not numbers
  (per-editor values were beyond the extracted section). **claimed** (method). Source:
  https://hyperlaneide.com/blog/hyperlane-vs-code-cursor-antigravity-zed-benchmark
- No searched primary source gave Lapce or "RSCode" (beyond §4.4/§6.1) a reproducible keystroke→paint or open-file methodology with
  absolutes this pass; Lapce speed claims encountered were qualitative reviews. **claimed** (gap). Do not budget Lapce numbers.
- A `vix` editor performance doc snippet (Criterion `editor/open`, `editor/typing` tables) was seen only as a search snippet in this pass —
  **snippet-only, excluded from §2**, listed in §6 as "re-read directly before any use". Source:
  https://github.com/vixide/vix/blob/main/docs/performance/index.md

### 7. Benchmark harnesses in Rust: criterion vs divan, iai-callgrind, dhat, flamegraph

- Criterion (book): statistical wall-clock benchmarking with confidence intervals, outlier reporting, baselines, and HTML reports; the
  book's own Fibonacci example shows typical `[26.029µs, 26.505µs]` CI output — and the getting-started page still installs `criterion =
  "0.3"` in the snippet, a **stale-docs** tell (**claimed**, docs hygiene). Sources:
  https://bheisler.github.io/criterion.rs/book/getting_started.html ; https://bheisler.github.io/criterion.rs/book/analysis.html
- Divan 0.1.21 (docs.rs): attribute API `#[divan::bench]`, requires Rust ≥1.80; `bench` (parallel-capable via `threads`) vs `bench_local`
  (single-thread, `FnMut`); `with_inputs` keeps input generation outside timing; built-in counters and an `Alloc Profiler` measuring
  `GlobalAlloc` usage; stats are fastest/slowest/median/mean with no baseline-diff machinery of Criterion's kind. **claimed** (crate docs).
  Sources: https://docs.rs/divan/latest/divan/index.html ; https://docs.rs/divan/latest/divan/struct.Bencher.html
- A 2026 internal comparison (mobile-agent research): Criterion bootstraps CIs and compares vs saved baseline; Divan "compares nothing";
  Tango runs A/B builds in lockstep; Glassbench stores means in SQLite. **claimed** (secondary research doc, version-pinned criterion 0.8.2,
  2026-02-04). Source: https://github.com/gesposito/mobile-agent/blob/main/docs/research/microbenchmarks.md
- Instruction-count gating (iai-callgrind/Gungraun): counting CPU instructions under Valgrind gives machine-independent, deterministic
  numbers suitable for tight CI thresholds (Smartcore benches uses a 120% alert threshold on GitHub-hosted runners, Linux-only, mirroring
  hot paths); Gungraun/Callgrind/DHAT variants feed Bencher with schema'd JSON. **claimed** (project docs) for the practice; determinism
  itself is the tool's design property. Sources: https://github.com/smartcorelib/smartcore-benches ;
  https://bencher.dev/learn/track-in-ci/rust/gungraun ; https://martinhicks.dev/articles/running-iai-callgrind-on-apple-silicon
- `dhat` (Rust): heap profiling via a global-allocator wrapper + heap-usage testing (`total/curr/max blocks|bytes`); the crate header warns
  it is **experimental**, may crash/hang/misbehave on some configs, maintenance is not a priority, only tracks allocations inside `main`
  (misses runtime pre/post-main), no memcpy tracking, needs release builds with debug=1. **claimed** (primary docs — heed the warning
  verbatim). Source: https://docs.rs/dhat/latest/dhat/index.html
- Profilers: `cargo flamegraph` (Inferno-based, pure Rust) recommends `samply` for a better macOS/interactive experience; `samply record`
  spawns the target and opens Firefox Profiler (flame graphs, timelines, per-line samples, local-only by default). **claimed** (project
  READMEs). Sampling profilers attribute *where* time goes; they do not replace the harness gate (§4). Sources:
  https://github.com/flamegraph-rs/flamegraph ; https://github.com/mstange/samply
- CI stability synthesis (no single source owns this; grounded in the above): wall-clock on shared runners is the noisy signal — the RSCode
  run (§6.1) openly reports load 8.8–24.1; instruction counts are the deterministic gate; wall-clock p95 belongs on a quiet/dedicated runner
  with fixed inputs and recorded load. **proposed** in §4, rationale **claimed** from the cited tool docs/projects.

### 8. Collaboration/CRDT — future hook only: what to reserve, what not to pay for

- Zed chose CRDTs over OT for multiplayer editing (experimented with OT in 2017, found CRDTs "more powerful and intuitive"; undo/redo
  expressed over the operation history). **claimed** (primary blog, 2022; architecture still current in Zed — verify scope before citing as
  state-of-art). Source: https://zed.dev/blog/crdts#undo-and-redo
- Eg-walker (EuroSys 2025, peer-reviewed): vs existing CRDTs "an order of magnitude less memory in the steady state" and "orders of
  magnitude faster" disk load; vs OT, merging long-diverged branches orders of magnitude faster; worst-case merge comparable to CRDTs.
  **measured** (paper abstract claims over trace benchmarks; read the paper's tables before quoting factors). Sources:
  https://arxiv.org/abs/2409.14252 ; https://dl.acm.org/doi/10.1145/3689031.3696076
- Loro native benchmarks (M2 Max, 2024-10-18; compression disabled for automerge+loro; automerge-paper dataset): automerge-apply 450.91ms
  (automerge) / 88.19ms (loro) / 15.63ms (diamond-types) / 4238.8ms (yrs); decode 506.30 / 0.189 / 2.19 / 3.82ms; list_random_insert_1k
  296.64 / 12.15 / 4.32 / 5.83ms. **measured** (as reported by Loro docs; vendor-published comparison — provenance matters). Source:
  https://www.loro.dev/docs/performance/native
- A native Rust CRDT snapshot dated 2023-01-27 in the Loro benchmark lineage reports wildly different absolutes for the same-named task
  (automerge-apply 6919.72ms, diamond-types 15.62ms, yrs 4187.30ms) — version/machine/task-definition drift. **measured** (as reported
  then/current page history). Report both eras; never average (D7). Source: https://github.com/zxch3n/crdt-bench-native
- JS CRDT benchmarks (dmonad, Yjs/Ywasm/Loro/Automerge): at N=6000 append, times 188/154/120/365ms and sharply different bundle sizes (Yjs
  69KB vs Automerge 1.74MB uncompressed). **measured** (as reported; JS/WASM boundary costs dominate — do not transfer absolutes to a Rust
  core). Source: https://github.com/dmonad/crdt-benchmarks
- Design reservation for scode (no CRDT cost now): an append-only operation/delta log at the buffer-crate boundary — each edit as (stable
  revision id, ordered insert/delete ranges with anchors expressible in byte+UTF-16+line/col), transaction grouping for undo, and snapshot
  (rope clone) cheapness. This is the xi/Zed shape: persistent rope + deltas already give snapshots and minimal invalidation (§1.5); paying
  per-character IDs/order edges now would tax every keystroke for a feature with no MVP line in scope. **proposed** (§4), precedent
  **claimed** from Zed/xi sources.

---

## 2. Numbers table

Every row: metric, value, source, conditions, label. "as reported" = the source's own measurement reproduced faithfully; conditions not
disclosed are stated as such. **Do not average rows that disagree (see §3).**

| # | Metric | Value | Source (accessed 2026-12-14) | Conditions | Label |
|---|---|---|---|---|---|
| 1 | Line-array memory, 35MB/13.7M-line file | ~600MB (~20× file); 40–60B/line object | VS Code blog 2018-03-23 | JS/Monaco era model impl | measured (as reported, stale) |
| 2 | Gap resize 1GiB | a little over 100ms | coredumped.dev 2023-08-09 | author's Rust gap buffer; machine not disclosed; GB=2^30 | measured (as reported) |
| 3 | Gap move 1GiB | 22ms | coredumped.dev 2023-08-09 | same as #2 | measured (as reported) |
| 4 | Rope open memory (Jumprope) | ~2× file size (1GB file) | coredumped.dev 2023-08-09 #memory-overhead | ideal filled/balanced; chart-based | measured (as reported) |
| 5 | Rope edit memory overhead (Crop) | "jumped almost 20x" after scattered edits | coredumped.dev 2023-08-09 #edit-overhead | search-replace/multi-cursor edits; chart-based | measured (as reported) |
| 6 | Zed rope point translation | up to 70% faster; throughput +250% | Zed blog 2024-11-18 (PR #19913 desc.) | production code claim in PR | measured (as reported) |
| 7 | offset_to_point kernel loop vs u128 mask | [56.914,57.001,57.096]ns vs [1.0478,1.0501,1.0529]ns (~57×) | Zed blog 2024-11-18 #the-optimization | isolated micro-benchmark; authors warn production ≠ micro | measured (micro) |
| 8 | Zed rope chunk size | 128B (2024-11) vs 2×CHUNK_BASE (2024-04) | Zed blogs 2024 | version drift, see D6 | claimed (code shown) |
| 9 | xi-rope leaf chunk range | ~511–1024B | docs.rs lapce-xi-rope | iterator docs | claimed |
| 10 | tree-sitter-rust first parse, 2,157 lines | 6.48ms; 9,908 B/ms | tree-sitter-rust README | vs rustc parse_crate 2ms (+5MB RSS); machine n/d | measured (as reported, stale) |
| 11 | tree-sitter incremental update after edit | "generally <1ms" | tree-sitter-rust README | no distribution given | claimed |
| 12 | ast-grep Rust core parse throughput vs C | +29.74% (equal weight, 7 langs) | ast-grep blog pt.4 2026 | parser-only gate, reused parser | measured (as reported) |
| 13 | ast-grep Rust tree traversal vs C | +10.16% | ast-grep blog pt.4 2026 | parse-once outside timing, preorder walk | measured (as reported) |
| 14 | ast-grep opencode outline Rust vs C | −22.2% user CPU; −21.6% wall; +7.91MiB RSS | ast-grep blog pt.4 2026 | one worker, real TS repo, byte-identical output | measured (as reported) |
| 15 | ast-grep stress-corpus peak RSS after fixes | 91.2MiB (earlier builds >1GiB) | ast-grep blog pt.1/pt.4 2026 | TS compiler test-baseline tree | measured (as reported) |
| 16 | ast-grep GLR audit | 1,139,623 stack nodes; 98.898% single-pred; ~127.4MB dead writes | ast-grep GLR post 2026 | 40 fixture files, instrumented | measured (as reported) |
| 17 | Mesquite parse ratio vs C tree-sitter 0.25.10 | geomean 0.71 (GCC13.4) / 0.72 (Clang21.1), 58 grammars | docs.rs mesquite_language 0.2.0 | vendor table; <1 = faster | claimed (vendor) |
| 18 | Mesquite first-use decode | "at most 0.1ms" (v0.2.0 docs) vs median 19ms, 0.1–619ms (DeepWiki) | docs.rs vs deepwiki | **conflict — see D3; do not average** | claimed (both) |
| 19 | tree-sitter-language-pack scaling | minimal 0.69× @8 threads; full 5.11× @8 threads | pack perf guide (direct read) | process-wide PARSE_LOCK; 2/426 grammars need it | measured (as reported) |
| 20 | Helix tree-house vs old bindings | +5–10% (author benchmarking) | helix PR #12972 (2025) | method detail not in extract; C 0.22→0.25 | measured (as reported) |
| 21 | Neovim has-ancestor? bound | limit 15 steps (arbitrary) | neovim PR #27783 (2024) | highlighter-only bound | claimed |
| 22 | LSP didChange payload, 1-char edit, 101-line Kotlin | Full 3,759B vs Incremental 236B (~15.9×) | namju.kim blog 2026 | single file/keystroke, blog measurement | measured (as reported, low n) |
| 23 | Extism reflect (host↔guest bulk copy) | 64KiB 224.45µs; 640KiB 2.0965ms; 6.25MiB 21.958ms; ~284–298MiB/s | dylibso blog (M2) | Criterion; 4-pass kernel copy; not WIT call cost | measured (as reported) |
| 24 | GPUI frame budget @120fps | 8.33ms/frame total | Zed blog 2023-03-07 | arithmetic (1000/120), incl. state+layout+FB | claimed (derived) |
| 25 | GPUI DirectX atlas uploads at startup | 1,321 paints; 275 misses; 275 UpdateSubresource; ~216MiB private at settle | zed issue #56349 (2026) | Win ARM64, GPUI 0.2.2, empty startup screen | measured (as reported) |
| 26 | Skia Paragraph long-word layout | 400k char ≈10s @w300; 1MB ≈60s; spaced <80ms | IntelliJ CMP-11202 | skiko 0.158.0-alpha02; fixed upstream, cherry-pick req. | measured (as reported, stale-fixed) |
| 27 | RSCode/VSCode/Zed window (21,627 files) | 0.83s / 1.10s / 1.07s | RSCode bench 2026-12-11 | Mac Studio M1 Max 32GB macOS27.2.1; load 8.8–24.1; median5 warm | measured (as reported*) |
| 28 | RSCode/VSCode/Zed ready (CPU settled) | 1.94s / 12.57s / 2.71s | RSCode bench 2026-12-11 | same run as #27; *project measuring itself | measured (as reported*) |
| 29 | RSCode/VSCode/Zed peak footprint | 199 / 1153 / 326 MiB | RSCode bench 2026-12-11 | tree-summed, 250ms sampling | measured (as reported*) |
| 30 | RSCode/VSCode/Zed peak RSS | 339 / 1956 / 564 MiB | RSCode bench 2026-12-11 | same run; RSS≠footprint, never mix | measured (as reported*) |
| 31 | RSCode/VSCode/Zed idle CPU 60–90s | 0.0% / 0.3% / 0.4% of one core | RSCode bench 2026-12-11 | same run | measured (as reported*) |
| 32 | Zed first frame, new window (hyperfine) | 258±78ms (210–475), n=10 | zed discussion #51187 | M2 Pro 32GB macOS15.5; log-line endpoint | measured (as reported) |
| 33 | Zed first frame, warm / clean-config | 225±18ms / 221±14ms, n=10 each | zed discussion #51187 | same machine; 7 extensions vs none | measured (as reported) |
| 34 | Keystroke floor (calibration client) | 0.54–0.57ms | cotty 2026-11 | headless compositor; method floor, terminal context | measured (as reported) |
| 35 | Fastest measured terminal keystroke→pixels | 1.54ms (skeleton 0.80ms) | cotty 2026-11 | same rig; not an editor number | measured (as reported) |
| 36 | Loro native: automerge-apply task | automerge 450.91ms; loro 88.19ms; diamond 15.63ms; yrs 4238.8ms | loro.dev native bench | M2 Max 2024-10-18; compression off (2 libs) | measured (as reported, vendor) |
| 37 | Loro native: list_random_insert_1k | 296.64 / 12.15 / 4.32 / 5.83ms (same order) | loro.dev native bench | same run as #36 | measured (as reported, vendor) |
| 38 | Native CRDT snapshot (2023-01-27 lineage) | automerge-apply 6919.72ms; diamond 15.62ms; yrs 4187.30ms | crdt-bench-native | older versions/machine; see D7 | measured (as reported then) |
| 39 | JS CRDT append N=6000 | Yjs 188ms; Ywasm 154ms; Loro 120ms; Automerge 365ms | dmonad/crdt-benchmarks | JS/WASM boundary; bundle 69KB–1.74MB | measured (as reported) |
| 40 | Grammar binary size (Rust integra­tion) | core+3 grammars 2.4MB; core+10 11MB; ast-grep CLI 49MB | siloscan issue #4 | x86_64 Linux release stripped; single machine | measured (as reported) |

`*` RSCode rows: the measuring project is a competitor in its own table. The method is externally executed (`port/tools/bench`, definitions
+ raw samples committed) which mitigates, but does not erase, provenance bias. Treat as best-available controlled data, re-run independently
before citing in a PRD budget.

---

## 3. Disagreements (conflicts kept separate, strongest evidence first)

- **D1 — Gap buffer vs rope "winner".** coredumped (2023, direct Rust benches) finds gap buffers better for local edits/memory/search, ropes
  better for non-local edits; Ropey/Zed argue ropes are the safe O(log N) default and gap buffers win only under localised patterns.
  Strongest evidence: coredumped's workload split itself (gap move 22ms/GiB vs rope-tree overheads after scattered edits) — both sides agree
  the winner is workload-dependent. Resolution for scode: benchmark with editing-traces (local typing) *and* non-local ops (replace-all,
  multi-cursor, format-on-paste); see §4. Sources: §1.3, §1.4 above.
- **D2 — Piece table "degrades over time" (xi, 2020) vs VS Code piece-tree success (2018).** xi's author reports piece-table degradation; VS
  Code ships piece-tree and only notes node-count growth hurting `getLineContent` (<1% of viewport cost) with normalisation deferred.
  Different languages (Rust vs JS/GC), different node payloads (line-indexed red-black tree vs plain piece list). Strongest evidence: VS
  Code's production hotspot analysis. Do not import xi's degradation claim into a Rust line-indexed design untested. Sources: §1.2, §1.5.
- **D3 — Mesquite first-use cost: ≤0.1ms vs median 19ms (max 619ms).** docs.rs v0.2.0 (2026-11-11) says in-place table reads make first use
  ≤0.1ms; DeepWiki's rendering of `docs/speed.md` says lazy blob decode median 19ms. Likely version/method drift (v0.1 decode vs v0.2
  in-place). Strongest evidence: neither is independently reproduced here; vendor doc is primary for v0.2.0, wiki is secondary. Action: if
  Mesquite is ever shortlisted, measure `set_language` first-use per grammar locally. Sources: §2.3 rows #17–18.
- **D4 — "+30% faster tree-sitter" vs end-to-end slower.** ast-grep's own arc: parser-only gate +~30% while the application was slower
  (construction/arena/traversal excluded), final retained scopes +29.74% parse / +10.16% traversal / −22.2% CPU end-to-end with +RSS.
  Strongest evidence: the end-to-end rerun with byte-identical output. Lesson is about benchmark scope, not about Rust vs C. Sources: §2.2.
- **D5 — Grammars needing serialisation: 372 vs 426.** Search snippet of the language-pack guide said 372; direct read 2026-12-14 says 426,
  with 2 requiring the lock. Direct read wins; counts drift as grammars are added. Source: §2.3.
- **D6 — Zed chunk size: `2*CHUNK_BASE` (Apr 2024) vs 128B (Nov 2024).** Evolution between posts, not an error to average. scode must tune
  chunk size empirically (128B vs 512B–1KiB xi-style) under its own traces. Sources: §1.4 row #8–9.
- **D7 — CRDT absolute times across eras.** automerge-apply: 6919.72ms (2023-01-27 lineage snapshot) vs 450.91ms (2024-10-18 Loro table,
  compression off) vs JS-side numbers in dmonad's suite. Versions, compression, machine, and task harness all differ; diamond-types is
  consistently ~15.6ms in both native snapshots, which cross-validates that one cell. Sources: §8 rows #36–39. Never merge eras into one
  ranking without re-running.
- **D8 — "Startup time" endpoints.** RSCode's *ready* (CPU-settled, 2.71s Zed) vs Zed discussion's *first frame* (225–258ms) vs VS Code user
  issues (~10–15s anecdotes) measure different endpoints on different machines/loads; the 1–2s Zed cold launches invisible to hyperfine show
  even same-endpoint means hide tails. Strongest evidence: RSCode's committed external method + Zed's own range (±78ms, intermittent tails).
  scode must publish all three endpoints (first frame / interactive / CPU-settled) with p50/p95. Sources: §6.1–6.2.
- **D9 — Glyph atlas vs no-atlas GPU rasterisation.** GPUI/Warp cache rasterised glyphs in atlases (OS rasteriser); HarfBuzz hb-gpu
  rasterises outlines in-shader with no bitmap atlas and no published timings. Both claim the fast path for different pipelines/eras (2023
  vs current docs). Strongest evidence: none comparative — this is an open A/B for scode, with the DirectX per-glyph-upload bug (#56349) as
  a concrete failure mode to avoid either way. Sources: §5.1–5.2.
- **D10 — Skia Paragraph long-word behaviour.** Issue measurements (10s/60s) are on a pinned pre-fix skiko alpha; upstream fixed the
  quadratic scan. Citing the issue as current Skia behaviour would be **stale**; citing it as a required regression corpus (minified lines)
  is correct. Source: §5.3 row #26.

### Stale advice explicitly called out (pre-2024 unless noted)

- Absolute ms from VS Code (2018), xi rope-science (2017), tree-sitter-rust README absolutes, and Warp's terminal glyph-atlas rationale
  (2022) — reuse reasoning, re-measure absolutes.
- "Copy chunks to one allocation to regex a rope" (coredumped Aug 2023) — superseded by the author's own 2024-04-01 `regex-cursor` update;
  Helix uses streaming search.
- Criterion book snippets pinning `criterion = "0.3"` — docs lag; pin from crates.io, not the book.
- Zed CRDT-vs-OT blog (2022) and xi retrospective (2020) as architecture *history*, not as current competitive measurements.
- Any "WASM is ~5–10% slower than native" folklore: the only such numbers found were an unverified 2026 feature-request proposal (§4.2).
  Measure Wasmtime compile/instantiate/call locally.

---

## 4. Recommended defaults for scode (each with fallback)

Budgets below are **proposed** acceptance targets to validate in scode's own harness (findings §1.6–§1.7 tooling), decomposed from the
sourced frame arithmetic (16.7ms @60Hz, 8.33ms @120Hz) — they are not sourced measurements.

| Area | Recommended default | Proposed budget / measurement | Fallback if measurement fails |
|---|---|---|---|
| Buffer core | Persistent rope/SumTree crate (own crate with its own benchmark, per AGENTS.md): chunked leaves with per-chunk `u128`-style indexes (newlines, UTF-16 units, chars) for O(1) chunk summaries; char-scalar or byte+`char_boundary` API chosen explicitly | Editing-traces sequential replay + non-local ops (replace-all 10k, multi-cursor bursts): buffer op p95 <0.5ms at 5MB, <2ms at 100MB file; memory-on-open ≤1.3× file size, ≤2× after scattered-edit corpus | If non-local ops pass but local typing p95 misses: gap-buffer front cache (contiguous hot window) over the rope, i.e. absorb coredumped's result architecturally; if memory misses: raise leaf size toward 512B–1KiB and re-tune |
| Buffer workload corpus | Ship `josephg/editing-traces` sequential set + synthetic non-local suites in `benchmarks/`; assert `endContent` equality | Same corpus every buffer iteration; report local vs non-local separately (D1) | If traces prove unrepresentative for code (LaTeX/prose heavy): add code-specific traces (paste, format, rename) before changing structure |
| Incremental parsing | Upstream tree-sitter C core via Rust bindings, reused `Parser` per buffer, `tree.edit` on each transaction, viewport-range queries only for highlight; injection layers parsed only when their range is visible/changed (Helix/Neovim pattern) | Reparse p95 <1ms per keystroke-sized edit on 200KB file; highlight of screenful <2ms; parser-create measured per grammar (do not assume Mesquite/ast-grep numbers, D3/D4) | If a grammar's external scanner serialises (global state): isolate that grammar behind a per-grammar worker/lock and degrade its highlight to async; if ast-grep-style Rust core is adopted, only for batch analysis, never as the editor's incremental path (it dropped incremental reuse) |
| Queries/highlight | Range-bounded `QueryCursor` with byte-range = viewport+margin; bound expensive predicates (`has-ancestor?` style) in the highlighter | Query on screenful of a 5MB file: p95 <2ms; invalidation = edited lines + injection parents only | If query cost blows up (non-rooted patterns, D-§2.4): cache captures per tree version keyed by (tree id, range, query id); recompute on version bump only |
| LSP client | One async runtime (Tokio default; keep runtime-agnostic seam per tower-lsp precedent); `Content-Length` framing; per-server session actors; monotonic per-doc versions; incremental sync when server declares it, validated against a shadow copy of buffer ranges, auto-fallback to full resync on mismatch/version gap | didChange payload on 1-char edit ≪ full text (order-of-magnitude check like §3.2's 15.9×); stale/`ContentModified` replies handled as silent retry-with-newest-version | If a server mishandles incremental sync: per-server config to force Full sync (correctness over bandwidth); if a server ignores cancellation: client-side timeout + drop-late-response by (server, method, version) key |
| LSP scheduling | Request-class policies: cancel-superseded for completion/hover/symbols; debounce/stale-drop for document-symbol/codelens-class (observed flicker); partial results streamed where offered | No user-visible flicker under typing-trace replay against a mock slow server; superseded responses never applied (generation check) | If debouncing hurts perceived freshness: shrink window per class from measurements, never remove generation guards |
| Multi-server | Routing table by (languageId, method) with explicit merge rules per method (diagnostics union+dedupe by range+message+source; completion merge+sort; definition first-success) and ID remapping | Two servers on same file in test fixtures: merged results deterministic, attributed, deduped | If merge semantics fight: default to single primary server per method with opt-in secondary (VS Code-like), avoiding multiplexer complexity |
| Extensions — isolation | Default third-party tier: WASM components (Wasmtime) with manifest-scoped WASI (no ambient FS/net), host API via WIT-style typed calls, fuel/time budgets calibrated per machine; first-party JS tier only if a concrete ecosystem need is PRD-approved | Measure locally: component compile (cold/cached), instantiate, first-call, steady-state call p95 for tiny/1KiB/64KiB payloads; budget: cached instantiate+first-call <50ms, tiny-call overhead <0.1ms — **proposed, must be replaced by local measurements** (Extism bulk numbers §4.3 are not this) | If WASM cold-start/call overhead fails budget: precompile+AOT cache at install (the 2026 Wasmer proposal's *idea*, with scode's own numbers); if JS ecosystem is required: out-of-process host process with per-extension crash isolation stronger than VS Code's shared-host model |
| Extensions — lifecycle | Lazy activation on declared triggers only (VS Code activation-event precedent); bundle to avoid many-small-files loading stalls | Editor startup with N dormant extensions ≈ startup with 0 (test like Zed discussion §6.2: clean vs loaded config first-frame delta reported) | If activation graph grows complex: cap MVP to manifest-declared triggers + explicit user enable, defer contribution-point generality |
| Rendering — shaping | OS shaping where available (CoreText/DirectWrite) behind a shaper trait; cache shaped runs keyed by (text, font, features) with frame-eviction of absent runs (GPUI pattern); pure-Rust fallback (HarfRust/cosmic-text class) for portability gaps | Shape changed lines only per frame; shaping p95 for one edited line <0.5ms (**proposed**) | If OS shaper unavailable/latent: fall back to HarfBuzz/harfrust path with identical cache keying; never shape offscreen document text on the frame path |
| Rendering — raster/atlas | Glyph atlas with per-frame *batched* uploads only (never per-miss synchronous upload — DirectX bug §5.2); sub-pixel variants only where the platform shaper actually produces them | Atlas-miss storms (cold font, scroll jump): upload cost batched per frame, no per-glyph driver calls; atlas memory capped with eviction | If atlas memory thrashes on CJK/emoji corpora: evaluate hb-gpu-style outline rasterisation as the alternative tier (D9 A/B), keeping the same shaping cache |
| Rendering — layout/damage | Line/paragraph-granular layout cache (never whole-document Paragraph per frame); layout invalidated by buffer deltas (line-cache-shadow pattern); long-unbreakable-line corpus in CI (minified/base64) | Scroll/typing frame: layout+shape only damaged lines; 1MB single-line file: open+first paint without quadratic blowup (regression test from CMP-11202, D10) | If a layout library shows superlinear behaviour on the corpus: chunk long lines at wrap-opportunities into layout blocks (hard-cap block size) |
| IME | Composition (pre-edit) string rendered as distinct inline state anchored at caret rect; commit converts to a normal buffer transaction (single undo step); font fallback covers composition scripts | CJK composition session in manual+automated tests: no committed-text corruption, caret tracks composition range | If platform IME hooks are unavailable on a backend: ship committed-text-only input there and gate IME-dependent input methods explicitly (documented limitation, not silent tofu) |
| Latency/startup acceptance | Report three endpoints (first-frame, interactive, CPU-settled) + memory (footprint and RSS separately) with p50/p95, machine+load+warmup disclosed (RSCode/Zed-discussion methods §6) | **Proposed** MVP bars (validate, then tighten): first frame p95 <400ms warm on reference machine; keystroke→paint p95 <16.7ms (one 60Hz frame) with typing-trace replay; idle CPU ≈0 after settle | If bars miss on shared CI hardware: move acceptance wall-clock to a dedicated runner and keep instruction-count gates in shared CI (next row) — never lower the bar silently |
| Benchmarks in CI | Wall-clock micro-benches (criterion *or* divan — pick one per crate, justify) for development numbers; **instruction-count gate** (iai-callgrind/Gungraun class) for regression blocking on shared runners; `dhat` heap-usage tests for buffer/allocation budgets (experimental crate — pin + expect breakage); flamegraph/samply for attribution only | Fixed inputs, committed traces, recorded load average; alert thresholds like Smartcore's 120% instruction gate (**proposed** starting point) | If callgrind is unavailable (platform): gate on allocation counts (dhat/divan Alloc Profiler) + median-of-n wall-clock on the dedicated runner |
| CRDT hook (reserve, don't pay) | Buffer API exposes: persistent snapshots (cheap clone), ordered delta list per transaction with stable revision counter, anchors expressible in bytes/UTF-16/line-col, undo grouping at transaction granularity; **no** per-char IDs, order edges, or speculative merge code | Snapshot+diff round-trip property tests now; zero measurable keystroke-path cost attributed to the hook (assert in bench) | If a future collaboration PRD arrives: evaluate Eg-walker-class designs (trace-benchmarked, §8) as a new operation-log layer *over* the delta API — the hook is the seam, not a down payment |

---

## 5. Query log (grouped, deduplicated; all issued 2026-12-14)

50 formulations were issued (≥3 per topic, varied wording). A minority of the first parallel batch errored and were re-issued sequentially
with alternate phrasings; the formulations below are the deduplicated set that constitutes the search record. Direct fetches (primary reads)
are listed after the queries.

Topic 1 — text buffers:
1. "ropey crate benchmark rope vs piece table text editor"
2. "VS Code piece tree buffer benchmark performance memory"
3. "josephg editing-traces dataset text editor benchmark"
4. "Zed rope data structure benchmark editing performance"
5. "xi-rope rope performance text buffer Rust"
6. "VS Code piece tree text buffer design documentation"
7. "ropey Rust rope crate performance chunk size"
8. "gap buffer vs rope benchmark coredumped text showdown"
9. "editing traces Joseph Gentle dataset editor operations"
10. "Zed editor rope sumtree chunk 128 bytes performance"

Topic 2 — incremental parsing:
11. "tree-sitter incremental parsing performance benchmark microseconds"
12. "tree-sitter grammar loading startup cost query performance Rust"
13. "ast-grep rewrite tree-sitter Rust performance why"
14. "tree-sitter highlight invalidation incremental reparsing cost editor"
15. "tree-sitter parsing speed MB/s benchmark official"
16. "tree-sitter incremental parsing speed official documentation MB per second"
17. "tree-sitter query performance large file range query"
18. "Helix editor tree-sitter highlight performance incremental"
19. "tree-sitter external scanner cost parsing slow grammar"
20. "Neovim tree-sitter highlighting performance redraw cost"

Topic 3 — LSP client:
21. "LSP client Rust async framing cancellation debounce performance"
22. "language server protocol incremental sync pitfalls didChange"
23. "tower-lsp Rust LSP server async runtime performance"
24. "VS Code language server client debounce cancellation request timeout"
25. "LSP multiple language servers routing capability negotiation"

Topic 4 — extension isolation:
26. "VS Code extension host architecture out of process cold start IPC overhead"
27. "Zed extensions WebAssembly WASI sandbox performance cold start"
28. "Lapce plugin WASM Extism performance overhead benchmark"
29. "WASM plugin sandbox capability isolation cold start milliseconds"
30. "Bun JavaScript runtime VS Code extension host startup performance"

Topic 5 — rendering:
31. "GPU text rendering glyph atlas HarfBuzz shaping performance editor"
32. "Zed GPUI text system glyph atlas rendering performance"
33. "Skia Paragraph text layout HarfBuzz performance"
34. "cosmic-text shaping HarfBuzz Rust text rendering performance"
35. "IME text composition GPU editor rendering input method"

Topic 6 — latency/startup budgets:
36. "Zed editor startup time milliseconds benchmark open file fast"
37. "Lapce editor startup time performance VS Code comparison benchmark"
38. "VS Code startup time memory benchmark seconds 2024"
39. "keystroke to paint latency budget editor 16ms 8ms measurement"
40. "editor open large file time benchmark RustCode RSCode"

Topic 7 — Rust benchmark harnesses:
41. "criterion vs divan Rust benchmark framework comparison"
42. "divan benchmark migration from criterion performance overhead" (errored; retried via docs.rs direct reads)
43. "iai-callgrind Rust benchmark instruction count CI"
44. "dhat Rust profiling memory benchmark heap allocations"
45. "cargo flamegraph samply Rust profiling benchmark stable CI"

Topic 8 — CRDT hook:
46. "CRDT collaborative text editing API design future hook rope delta"
47. "Automerge vs Yrs CRDT text editing benchmark performance"
48. "Zed CRDT rope delta operation log collaboration design"
49. "eg-walker collaborative editing benchmark faster smaller traces"
50. "Loro CRDT text performance benchmark Rust"

Direct primary reads (fetch, 2026-12-14): VS Code text-buffer blog; coredumped text showdown; Zed rope-sumtree + rope-optimizations blogs;
josephg/editing-traces README (repo + raw sequential README); tree-sitter-rust README; ast-grep tree-sitter end-to-end post; LSP 3.18 spec;
VS Code Extension Host docs (+`.md` variant) and high-CPU wiki; Zed extensions blog; Extism/Dylibso performance blog; Zed GPUI 120fps blog;
Warp glyph-atlas blog; HarfBuzz hb-gpu docs; tree-sitter-language-pack performance guide; helix PR #12972; neovim PRs via search extracts;
RSCode README + `port/results/benchmark.md` (raw); Loro native benchmarks; dhat docs.rs; divan docs.rs (index + Bencher); Criterion book
getting-started; samply + cargo-flamegraph READMEs; Zed discussion #51187 (startup hyperfine); VS Code issues #161627/#235945/#205261 and
vscode-languageserver-node #889/#578 via search extracts.

---

## 6. Reading list (ranked by value for scode decisions)

1. **coredumped.dev, "Text showdown: Gap Buffers vs Ropes" (2023) + 2024 regex update** — the only direct Rust rope-vs-gap bench found;
   defines the local/non-local split that decides scode's buffer API. https://coredumped.dev/2023/08/09/text-showdown-gap-buffers-vs-ropes
2. **VS Code, "Text Buffer Reimplementation" (2018)** — piece-tree design, production hotspot lesson (`getLineContent`), memory blowup
   autopsy. Absolutes stale, reasoning gold. https://code.visualstudio.com/blogs/2018/03/23/text-buffer-reimplementation
3. **ast-grep tree-sitter series, esp. Part 4 end-to-end (2026)** — benchmark-scope failure and repair; read before trusting *any* parser
   headline number. https://ast-grep.github.io/blog/tree-sitter-end-to-end
4. **Zed, "Rope & SumTree" + "Rope Optimizations, Part 1" (2024)** — SumTree-as-rope, snapshot/concurrent rationale, `u128` chunk indexing
   with honest micro-vs-prod caveats. https://zed.dev/blog/zed-decoded-rope-sumtree ;
   https://zed.dev/blog/zed-decoded-rope-optimizations-part-1
5. **RSCode benchmark method + raw results (2026-12-11)** — template for scode's own startup/memory acceptance (three endpoints, load
   disclosure, tree-wide sampling). https://raw.githubusercontent.com/rokartur/rscode/main/port/results/benchmark.md
6. **LSP 3.18 spec, Text Document Synchronization + base protocol** — normative sync, version, framing, cancellation rules scode must
   implement exactly.
   https://microsoft.github.io/language-server-protocol/specifications/lsp/3.18/specification/#textDocument_synchronization
7. **josephg/editing-traces + Eg-walker paper (EuroSys 2025)** — the workload corpus for buffer *and* any future CRDT evaluation; traces
   exist because ad-hoc benches mislead. https://github.com/josephg/editing-traces ; https://arxiv.org/abs/2409.14252
8. **Zed GPUI post (2023)** — 8.33ms frame accounting, OS shaping cache, atlas discipline. https://zed.dev/blog/videogame
9. **VS Code Extension Host docs + high-CPU wiki** — process-isolation benefits *and* the shared-single-threaded-host failure mode scode
   should improve on, not copy. https://code.visualstudio.com/api/advanced-topics/extension-host ;
   https://github.com/microsoft/vscode/wiki/Explain-extension-causes-high-cpu-load
10. **Zed extensions/Wasmtime walkthrough (2024)** — concrete component/host wiring and manifest-versioned API; the starting point for
    scode's WASM tier design. https://zed.dev/blog/zed-decoded-extensions
11. **Helix tree-house PR #12972 + 25.07 highlights; Neovim injection PRs** — current editor practice for incremental injections and bounded
    predicates. https://github.com/helix-editor/helix/pull/12972 ; https://github.com/neovim/neovim/pull/24647
12. **tree-sitter-language-pack performance guide** — measured serialisation lock cost and Criterion fixture design (11/97/723 lines × 4
    languages). https://docs.tree-sitter-language-pack.xberg.io/guides/performance
13. **Extism reflect benchmark (Dylibso)** — measured host↔guest bulk-copy costs to calibrate (and not confuse with) WIT call overhead.
    https://dylibso.com/blog/how-does-extism-work
14. **dhat docs (warning included) + Smartcore/Gungraun CI setups** — heap budgets and deterministic instruction gating for shared CI.
    https://docs.rs/dhat/latest/dhat/index.html ; https://github.com/smartcorelib/smartcore-benches
15. **IntelliJ CMP-11202 (Skia long-word)** — one-issue regression corpus for pathological lines; keep the fixture even though upstream
    fixed the bug. https://youtrack-production.pub.aws.intellij.net/issue/CMP-11202
16. **xi retrospective + Rope Science series** — historical design reasoning (worst-case rope argument, minimal invalidation); read as
    history with §3's stale warnings attached. https://raphlinus.github.io/xi/2020/06/27/xi-retrospective.html ;
    https://xi-editor.io/xi-editor/docs/rope_science_12.html
17. **vix performance doc (re-read directly before citing)** — snippet-only in this pass; its `editor/open`/`editor/typing` tables look like
    useful method templates. https://github.com/vixide/vix/blob/main/docs/performance/index.md

---

## Appendix: evidence gaps the next research/PRD step must close locally

- Wasmtime component compile/instantiate/first-call milliseconds (cold + cached) on scode's target machines — no primary numbers found
  (§4.3).
- Bun-vs-Node extension-host IPC/cold-start deltas — no primary numbers found (§4.4).
- IME composition→paint latency — no numbers found (§5.4).
- Mesquite vs upstream C tree-sitter first-use + incremental reparse on scode's grammars (D3).
- Any Lapce/Cursor-class controlled keystroke→paint dataset — only qualitative claims found (§6.4).
- Zed chunk-size sensitivity (128B vs 512B–1KiB) under editing-traces + non-local suites (D6).