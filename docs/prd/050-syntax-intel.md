# 050 — Syntax intelligence, language packs and ast-grep

| | |
|---|---|
| Status | Draft |
| Depends on | [040](040-editor-substrate.md), [ADR-0007](../adr/0007-tree-sitter-packaging.md) |
| Owns | Highlighters, language packs, structural search, outline |
| Last updated | 2026-12-14 |

## 1. Job

Give the Editor accurate colors, folds and brackets for the six languages we promise (indent uses
Editor `autoIndent` until U10), and
give the user structural search/rewrite across the workspace — without parsing anything on the UI
thread, and without shipping a language server for things a grammar can answer.

## 2. What NSH already gives us

- `nsh/base` `Editor` ships >50 languages by name/alias/extension/filename and performs highlighting
  itself; code/Latin wrapping and line-by-line re-highlighting after edits are internal.
- Custom languages/highlighters are **Rust-only** registration:
  `register_language(&LANG)` and `register_highlighter("name", || Box::new(H::default()))` in
  `registry.setup(...)`, with `EditorToken::from_scope` style tokens and documented time budgets.
- The Editor exposes `foldRanges` for custom folding and `decorations` for range styling.

So scode's syntax work is:
1. Ship **language packs** (grammar + queries + metadata) for the languages we promise.
2. Implement a tree-sitter **highlighter** in `scode-syntax` and adapt it to NSH's registration API
   in `scode-native` (cores stay NSH-free; the adapter is the only place that names NSH traits) and
   keep it within the time budget.
3. Provide fold/bracket data to the Editor (props or query output); indent is Editor `autoIndent`
   until upstream U10.
4. Own **structural search** (ast-grep) in `scode-search`, because NSH does not.

## 3. Language pack format

```text
crates/scode-languages/
├─ packs/
│  ├─ rust/
│  │  ├─ pack.toml            # id, extensions, filenames, comment tokens, LSP recipe
│  │  ├─ queries/highlights.scm
│  │  ├─ queries/folds.scm
│  │  ├─ queries/brackets.scm
│  │  └─ queries/textobjects.scm (P1)
│  └─ typescript/ … python/ … json/ … markdown/ … go/ …
└─ src/lib.rs                 # registry: id -> Pack { grammar, queries, metadata }
```

`pack.toml`:
```toml
id = "rust"
extensions = ["rs"]
filenames = []
line_comment = "//"
block_comment = ["/*", "*/"]
lsp = "rust-analyzer"          # recipe id, optional
grammar = "tree-sitter-rust"   # crate, statically linked
version = 1
```

Rules:
- Pins: `tree-sitter = =0.27.3`, `tree-sitter-highlight = =0.27.3` (MIT, default features); grammar crates
  statically linked with an ABI assert at build. `tree-house` (dynamic loading) is P2, not v1.
- Grammars are **statically linked** crates in v1 (no dylib loading, no network installs).
  A pack may be feature-gated per platform only if size demands it.
- Queries are compiled at startup for the active grammar; a broken query disables that aspect
  (folds, highlights) and logs, never crashes.
- Pack version and grammar ABI are pinned together; upgrades are a code change with a golden test.
- A missing pack = plain text with a one-time notice; no automatic downloads.

P0 packs: TypeScript/TSX, Rust, Python, JSON, Markdown, Go. P1: TOML, YAML, CSS, HTML, Bash, C/C++.

Binary-size budget: grammar code for the six P0 packs ≤ 12 MB per platform (research B: core + 10
grammars ≈ 11 MB stripped, one machine); measured in CI. If exceeded, feature-gate the largest pack
and ship it as a separate signed language pack (P1).
The Editor's built-in languages cover the rest until a pack exists.

## 4. Highlighter architecture

```text
Editor change (buffer)
  → NSH asks registered highlighter for tokens (off engine/UI thread, time-budgeted)
  → scode highlighter:
       1. map changed byte ranges to parser edits
       2. tree-sitter parse with old tree (incremental)
       3. run highlights query on changed + viewport ranges
       4. map captures to EditorToken (scope → token)
       5. return tokens within budget; remainder scheduled next slice
```

- **Parser ownership:** one `Parser` per document per language, reused; pooled across documents,
  dropped after 60 s idle. Trees are immutable snapshots tagged with document revision. Implement
  the highlighter's `guess()` (fresh-state context) so jump-to-end colors the visible window
  immediately; otherwise colors lag until the parse frontier catches up.
- **Readiness check:** at startup, log/assert per-language syntax readiness; a registered language
  must not silently render plain because a grammar or highlighter failed to load.
- **Incremental edits:** the NSH highlighter trait receives `EditorTextEdit` (a tree-sitter-shaped
  `InputEdit`) per change via `EditorHighlighter::edited`. **`edited()` may run on the engine thread**
  when no job is out, so it must be O(edit) and record-only; the actual reparse happens in the
  `highlight` job. `EditorText::rope()` supports chunked reads (`parse_with`). Use these as the only
  source; do not diff in `scode-doc` for highlighting. If an injection layer outlives its parent
  tree, re-parse that layer only.
- **Budget:** NSH supplies the slice budget (≈25 ms native, ≈4 ms wasm) and expects the highlighter
  to return within it, with at least one line of tokens; returning `false` asks to be called again.
  We cannot choose the slice. Our bench target is 8 ms p95 for a 1k-line file; never block paint.
- **Token mapping:** the Editor exposes **8 theme token kinds**; it cannot colour variables,
  operators, punctuation, or constants as distinct classes. Map captures into those 8 and render
  extra classes (variables/operators/punctuation) with decorations when they matter; golden tests
  must assert only expressible classes. Do not promise 13 classes.
- **Injections:** Markdown fences and TSX embedded CSS/HTML (P1). Injection layers are separate
  trees with their own parsers; budgets split.
- **Caching:** per-document token cache keyed by revision + range; LRU bounded by 8 MB per doc,
  128 MB total. Dropped on language change and on memory pressure.

## 5. Folds, indents, brackets

- **Folds:** `folds.scm` yields ranges; pass as `foldRanges`. Indent-based folding is the fallback.
  Fold state is **not** preserved across edits: typing inside a folded region unfolds it, and
  crossing/duplicate ranges are normalized away. Treat folds as hints and re-assert the desired
  folded set after edits when it matters (U9 adds a `fold_candidates()` readback).
- **Indents:** there is **no indent-hint API** in 0.9.0; the only hook is a whole-line predicate.
  The Editor's `autoIndent` handles the default. Grammar-accurate newline indent needs upstream U10
  (`indent_for(prev_lines, token)`) or scode owning the newline command; do not claim it in M1.
  Packs may ship `indents.scm` only for future U10/format use, not as an M1 deliverable.
- **Brackets:** `brackets.scm` + a scanner fallback; match at caret, ignore strings/comments using
  tree-sitter node ancestry; highlight pair via decorations if the Editor does not do it natively.
- **Text objects (P1):** function/class/parameter ranges for future select/expand commands.

## 6. Structural search with ast-grep

`scode-search` embeds `ast-grep-core` + `ast-grep-language` (MIT), not the CLI.

Scope:
- Pattern search: `console.log($A)`, `fn $NAME($$$ARGS) { $$$BODY }`.
- YAML rule support: `rule` (pattern/kind/inside/has/not), `constraints`, `fix`.
- Languages: the six P0 packs + any language with a registered grammar.
- Search modes: workspace (default), current file, selection (P1).
- Results: file, range, matched text, captures, optional rewrite preview.
- Rewrite: dry-run diff, apply as workspace edit through `scode-workspace`; never writes files
  itself.
- Concurrency: walk files with `scode-index` path list; parse per file on the search pool; skip
  files > 2 MB unless opted in; cancellation at file boundaries and every 2k nodes.
- Security: rules come from the user or an extension; parse time and match steps are bounded
  (fuel = node/visit budget, e.g. 2M visits per file) so a pathological rule cannot hang a worker.

API sketch:
```rust
pub struct StructuralQuery { pub language: LangId, pub pattern: String, pub rule: Option<String> }
pub struct StructuralMatch { pub path: PathBuf, pub range: TextRange, pub captures: Vec<(String, TextRange)> }
pub fn search(index: &dyn FileIndex, q: &StructuralQuery, sink: &mut dyn MatchSink, cancel: &CancelToken) -> Result<()>;
```

## 7. Outline and symbols

- Outline: tree-sitter `tags.scm`/symbol query (P1) with LSP `documentSymbol` as the richer source
  when a server is active; merge by range, prefer LSP names.
- Breadcrumbs: computed from the smallest enclosing symbol at the caret (tree-sitter), no LSP needed.
- Workspace symbols: LSP only (P1).

## 8. Performance budgets

| Path | Budget | Method |
|---|---|---|
| Initial highlight for 1k visible lines | ≤ 30 ms | bench + trace |
| Incremental reparse after 1 char | ≤ 8 ms p95 (1k-line file) | bench |
| Highlighter call returns within supplied budget | 100% of calls; ≥ 1 line | trace/assert |
| Fold query | ≤ 1 ms | bench |
| Structural search 10k files | first results ≤ 300 ms, full ≤ 8 s | bench |
| Pack startup registration | ≤ 5 ms per pack | trace |

Benches: `scode-syntax/benches` with Divan; fixtures from vscode/zed/rust repos; instruction counts
via iai-callgrind for parse+query hot paths. Golden tests assert token classes for fixture files.

## 9. Failure modes

| Failure | Behavior |
|---|---|
| Grammar/query load error | Pack disabled, plain text, one-time toast with path; other packs unaffected |
| Highlighter over budget | Return partial tokens, schedule continuation; never block paint |
| Revision gap | Reparse from last full snapshot; count metric |
| Pathological query/rule | Kill after visit budget; report "rule too expensive" |
| Grammar ABI mismatch | Refuse pack at build (static linking), never at runtime |
| Large file | Highlights only visible rows; > 20 MB highlighting off by default |

## 10. Acceptance criteria

1. Six P0 packs highlight correctly on golden fixtures (token-class snapshots) and after 100 random
   edits (incremental == full parse result).
2. Every highlighter call returns within the supplied budget (100%, ≥1 line); 1k-line edit reparse
   ≤ 8 ms p95; no parse runs on the engine turn.
3. Folds/brackets work for Rust/TS/Python/Go; indent is Editor `autoIndent` + the whole-line
   rule. Grammar-accurate indent only if U10 lands; JSON/Markdown folds only.
4. Structural search returns correct matches for 20 canonical patterns per language and applies
   rewrites atomically through the workspace layer.
5. Missing grammar never breaks the editor; fallback is visible and dismissible.
6. ast-grep rule with a catastrophic pattern is stopped by the visit budget (test fixture).

## 11. Open questions

- Do tokens move correctly on multi-caret edits and snippet placeholder changes (S1)?
- Does re-asserting `foldRanges` after edits behave (typing inside a fold currently unfolds it)? S1.
- Does `EditorTextEdit` include enough context for injection layers (byte ranges + old/new)? Verify in
  S1 with a TSX file containing CSS.
- Use the upstream C tree-sitter for the editor's incremental path; ast-grep's Rust rewrite is for
  batch structural search only, and only if its own benchmarks hold (research B: it dropped
  incremental reuse). Check the fork's license before adopting.
