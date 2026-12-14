# Brief W5-syntax — `crates/scode-syntax` + `crates/scode-languages` (Rust + JSON packs)

Worktree: `/home/thragg/nsh/scode-wt-w5-syntax` (branch `opt/w5-syntax`).
Scope: `crates/scode-syntax/**` and `crates/scode-languages/**` only (+ report `research/notes/W5-syntax.md`).

## Environment (headless VM "usr1")
- `export PATH="$HOME/.cargo/bin:$HOME/.local/bin:$PATH"` in every shell (cargo and hc live there).
- **Private target dir, never `/tmp`** (small tmpfs): `export CARGO_TARGET_DIR=$HOME/cache/w5-syntax-target` for every cargo command. `/tmp/opencode/<name>` is fine only for tiny scratch files.
- `references/` clones live ONLY in the main checkout at `/home/thragg/nsh/scode/references/<name>` (gitignored, absent in your worktree). Use those absolute paths. Authoritative crate sources are under `~/.cargo/registry/src/*/<crate>-<version>/` once cargo has fetched them.

## Hard rules (AGENTS.md + docs/project-structure.md §3)
- Scope: ONLY the crate directories named above, plus your report. Never touch root `Cargo.toml`, other crates, `docs/`, `specs/`, `references/`, or git state other than the one commit named below.
- Dependencies: use `<name>.workspace = true` for every pin in root `Cargo.toml` `[workspace.dependencies]`. If a needed crate is NOT listed there, or a listed pin is wrong, STOP and report it with the crates.io citation (`https://crates.io/api/v1/crates/<name>`); do not add or change a version silently.
- Crate-level `#![forbid(unsafe_code)]` (grammar crates are dependencies; their C code is not yours) and `#![deny(missing_docs)]` in `src/lib.rs`; document every public item.
- Public APIs return `scode_proto::ScodeResult<T>` (`ScodeError` with stable codes) for every fallible operation; NO panic on any public input (no `unwrap`/`expect`/`assert`/`panic!` outside `#[cfg(test)]`, no indexing without a bounds proof, no arithmetic that can overflow on `usize`/`u32` at document boundaries). Use `#[cold]` error paths and `#[inline]` on thin accessors (the W1 pattern in `crates/scode-proto/src`).
- Dependency direction: run `cargo tree -p scode-syntax -e normal --prefix none | awk '{print $1}' | sort -u` (same for scode-languages) and paste the result in your report; it must contain none of: tokio, nsh, scode-doc, lsp-types, serde_json, std::fs use.
- Performance: every budget below needs a Divan bench (`crates/scode-syntax/benches/syntax_bench.rs`, `harness = false`) with the named fixture, a measured number, and a written fallback if the budget is missed. Never invent a number; label estimates as estimates.
- Verification (all must pass before reporting; private target dir):
  ```sh
  cargo fmt -p scode-syntax -p scode-languages && cargo fmt -p scode-syntax -p scode-languages -- --check
  cargo test -p scode-syntax -p scode-languages
  cargo clippy -p scode-syntax -p scode-languages --all-targets -- -D warnings
  cargo bench -p scode-syntax --no-run
  cargo doc -p scode-syntax -p scode-languages --no-deps -D warnings
  ```

## Skills to read first (absolute paths; also installed under ~/.config/opencode/skills/)
- /home/thragg/nsh/scode/references/hmziqrs-ai/languages/rust/rust-superopt/SKILL.md (bench-first entry; release profiles; container/layout choices)
- /home/thragg/nsh/scode/references/hmziqrs-ai/languages/rust/rust-fast-path-equivalence/SKILL.md (**the** standard for "incremental == full": prove equal results across fallback, revision-gap and cache states)
- /home/thragg/nsh/scode/references/hmziqrs-ai/languages/rust/rust-ownership-reuse/SKILL.md (no deep clones in the edit path; buffer reuse)
- /home/thragg/nsh/scode/references/hmziqrs-ai/coding/test-quality-guardrails/SKILL.md

## Required reading
- `docs/prd/050-syntax-intel.md` (§3 pack format, §4 highlighter architecture, §5 folds/brackets, §8 budgets, §9 failure modes, §10 acceptance) — the spec.
- `docs/adr/0007-tree-sitter-packaging.md`, `docs/adr/0011-rust-core-crates.md` (tree-sitter 0.27.3 + tree-sitter-highlight 0.27.3, static grammars, ABI assert).
- `docs/project-structure.md` §2–§3 (scode-syntax: proto + tree-sitter only; scode-languages: syntax + proto; forbidden: LSP, UI, disk, doc).
- `/home/thragg/nsh/scode/references/nsh/crates/nsh-base/src/editor/highlight.rs` and `.../editor/buffer.rs` (lines 1–40: EOL normalisation on input): the NSH highlighter contract you must be shaped for — `EditorTextEdit` (tree-sitter `InputEdit`-shaped), `edited()` record-only O(edit), `highlight()` returning `false` to be called again, the **8 theme token kinds** (cite the file:line of the enum), byte-based `EditorText`. `docs/prd/040-editor-substrate.md` §5.4 explains why byte-based here.
- `~/.cargo/registry/src/*/tree-sitter-highlight-0.27.3/src/lib.rs` (HighlightConfiguration / HighlightIter / `changes` API) and `~/.cargo/registry/src/*/tree-sitter-rust-0.24.2/queries/` (highlights.scm etc. — use what ships, write what does not).
- `research/nsh-integration.md` and `research/rust-core-audit.md` §3 for the incremental pattern Helix/NSH use.

## Dependencies (all `workspace = true`)
`scode-proto`, `tree-sitter`, `tree-sitter-highlight`, `tree-sitter-language` (scode-syntax); plus `tree-sitter-rust`, `tree-sitter-json`, `toml` (scode-languages). Dev: `proptest`, `divan`. **Nothing else.**

## Contract (design it; these are the shapes the UI boundary will consume — keep NSH out)
`scode-syntax`:
- `TokenKind`: exactly the 8 NSH theme token kinds (names per the nsh-base enum; cite file:line in a doc comment). `EditorToken { range: ByteRange (u32 bytes, half-open), kind: TokenKind }`.
- `LanguageId` (interned `u16`/`u32` + name table, no String per token). `Pack { id, extensions, filenames, line_comment, block_comment, grammar: tree_sitter::Language, highlights: Query, folds: Option<Query>, brackets: Option<Query>, lsp_recipe: Option<String> }` compiled once at registration.
- `Registry`: `register(&mut self, pack: Pack) -> ScodeResult<Vec<PackWarning>>`, `by_id`, `by_path(&Path)`, `by_first_line(&str) -> Option<LanguageId>` (shebang/modeline), `get(LanguageId) -> Option<&Pack>`.
- `Document`: one `Parser` + `Tree` + source snapshot (`Arc<str>`/`Vec<u8>`; **no scode-doc dependency**). Methods: `open(&Registry, LanguageId, text: &str) -> ScodeResult<Self>`; `edited(&mut self, edits: &[InputEdit])` **record-only, O(edits)** (apply `tree.edit` only; reparse deferred); `reparse(&mut self, text: &str) -> ScodeResult<ChangedRanges>` (incremental with the old tree; return changed ranges); `highlight(&self, range: ByteRange, budget: Duration) -> TokenBatch { tokens: Vec<EditorToken>, complete: bool, next_from: u32 }` (stop at budget with at least one line emitted; `complete=false` means "call again from next_from"); `folds(&self) -> ScodeResult<Vec<ByteRange>>` (crossing/duplicate ranges normalised away, whole lines only); `brackets_at(&self, offset: u32) -> ScodeResult<Option<(ByteRange, ByteRange)>>` (ancestry check for strings/comments; scanner fallback when no query).
- `HighlightEngine`: per-document `Document` pool keyed by doc id (LRU by 60 s idle), per-doc token cache keyed by `(Revision, ByteRange)` LRU-bounded (8 MB/doc, 128 MB total), dropped on language change; `document_mut(doc)` accessor. All synchronous, single-thread (NSH calls it off the engine thread).
- A broken query disables only that aspect (`folds: None`) and is reported through `PackWarning` — never a crash.
`scode-languages`:
- `packs/rust/pack.toml` + `queries/{highlights,folds,brackets}.scm`, same for `packs/json/` (exact §3 format; parse with `toml`), embedded with `include_str!` at build.
- `pub fn builtin_packs() -> ScodeResult<Vec<PreparedPack>>` and `pub fn register_all(registry: &mut Registry) -> ScodeResult<Vec<PackWarning>>`; **ABI assert**: a unit test that each grammar's `tree_sitter_language::LANGUAGE_VERSION` / `MIN_COMPATIBLE_LANGUAGE_VERSION` is accepted by tree-sitter 0.27.3 (parse a one-token source with each grammar and assert no `Parser::parse` error of kind `LanguageVersion`/`ABI`; cite the API used).

## Budgets (050 §8) — Divan benches in `crates/scode-syntax/benches/syntax_bench.rs`, fixtures generated in-crate (1k-line and 10k-line Rust source) — NOT the vscode/zed clones
| bench | budget |
|---|---|
| `initial_highlight_1k_lines` | <= 30 ms |
| `incremental_reparse_1char_1k` (p95 over 100 edit positions via `with_inputs`) | <= 8 ms p95 |
| `fold_query_1k` | <= 1 ms |
| `register_pack` (per pack) | <= 5 ms |
| `highlight_slice_budget_respected` | 100% of calls return within budget with >= 1 token |
Written fallback if missed: partial tokens + continuation (already the contract); narrow the query to the viewport; document.

## Correctness (acceptance 050 §10.1, §10.2, §10.5 and the §9 failure table)
- Golden token test: a committed Rust fixture file with an expected `Vec<(line, col, kind)>` snapshot; assert only the 8 expressible kinds.
- **Incremental == full after 100 random edits** (proptest: random insert/delete/replace positions incl. multi-byte UTF-8; after each edit `reparse` incrementally, then build a fresh `Document` on the same text; assert `root_node.to_sexp()` equal AND full-document highlight token vectors equal). Include the revision-gap case (several `edited()` calls without reparse, then one reparse).
- `edited()` is record-only: a test asserting no parse happens (test-only counter or tree id/range unchanged) and O(edits) (bench 1 vs 100 edits).
- Unknown language: `by_path("x.unknown")` is `None`; `Document::open` on an unregistered id is `Err(E_NOT_FOUND)`.
- Broken query (a deliberately malformed `.scm` in a test pack) disables that aspect and yields a `PackWarning`; other aspects still work.
- Fold ranges normalised; JSON pack folds only.

## Deliver
1. Report `research/notes/W5-syntax.md` (<= 70 lines): files, public API summary, dependency-direction output, test counts, bench table (name, fixture, median/p95, budget, verdict), honest misses with the written fallback, open questions, reviewer focus.
2. Commit on your worktree branch (DO NOT push): `git add crates research/notes/W5-syntax.md && git commit -m "feat(syntax,scode-languages): <summary>"`.
3. Notify: `hc send t5g 'w5-syntax: DONE <one-line summary with the key budget numbers>'` (or `w5-syntax: BLOCKED <reason>`).
Do NOT start subagents.
