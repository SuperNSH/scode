# W5-syntax — scode-syntax + scode-languages

| | |
|---|---|
| Status | Implemented and verified on branch opt/w5-syntax; 1 budget miss below |
| Owner | W5-syntax worker (brief research/briefs/W5-syntax.md) |
| Last updated | 2026-12-14 |
| Depends on | docs/prd/050-syntax-intel.md, ADR-0007, ADR-0011, docs/project-structure.md |

## Files
- crates/scode-syntax/{Cargo.toml, src/{lib,token,pack,document,engine}.rs, benches/syntax_bench.rs} (new: token/pack/document/engine, bench harness=false)
- crates/scode-languages/{Cargo.toml, src/lib.rs, packs/rust/{pack.toml,queries/{highlights,folds,brackets}.scm}, packs/json/{pack.toml,queries/{highlights,folds}.scm}, tests/{acceptance.rs,fixtures/golden.rs}}
- This report. Cargo.lock was regenerated locally (new edges) and left unstaged per the brief's exact git-add list.

## Public API summary
- scode-syntax token: TokenKind (exactly the 8 NSH EditorToken kinds, data.rs:380), EditorToken{range:ByteRange,kind}, TokenBatch{tokens,complete,next_from}, token_kind_for_capture (NSH from_scope precedence, highlighter.rs:256).
- scode-syntax pack: LanguageId (interned u32 + registry name table), PackSpec, Pack{id,extensions,filenames,line_comment,block_comment,grammar,highlights:Query,folds,brackets,lsp_recipe} via Pack::compile (broken folds/brackets -> None+PackWarning, broken highlights -> E_PARSE), PackWarning/PackAspect, Registry::{register,by_id,get,by_name,by_path,by_first_line(shebang/vim/emacs),name,len,packs}, language_from_fn.
- scode-syntax document: Document::{open(Registry,LanguageId,&str),edited(&[InputEdit]) record-only, reparse(&str)->ChangedRanges, highlight(ByteRange,Duration)->TokenBatch (90% collect deadline, first-line guarantee, stale-refused while edits pending), folds(), brackets_at(u32) query+scanner fallback with string/comment ancestry}, accessors incl. revision/parse_count/sexp; input_edit() builder.
- scode-syntax engine: HighlightEngine{insert,document,document_mut,highlight(cache keyed (Revision,ByteRange), LRU 8MB/doc + 128MB total),invalidate_cache,total_cache_bytes,prune_idle(MAX_IDLE=60s)}.
- scode-languages: PreparedPack (= scode_syntax::PackSpec), builtin_packs() (embedded pack.toml via toml crate + include_str! queries/grammars), register_all().

## Dependency direction (cargo tree -e normal --prefix none | awk '{print $1}' | sort -u)
- scode-syntax: aho-corasick, memchr, proc-macro2, quote, regex, regex-automata, regex-syntax, scode-proto, scode-syntax, serde, serde_core, serde_derive, smallvec, streaming-iterator, syn, thiserror, thiserror-impl, tree-sitter, tree-sitter-highlight, tree-sitter-language, unicode-ident
- scode-languages: same as above plus scode-languages, serde_spanned, toml, toml_datetime, toml_parser, toml_writer, tree-sitter-json, tree-sitter-rust, winnow
- Verdict: none of tokio, nsh, scode-doc, lsp-types, serde_json; grep shows no std::fs use. (scode-syntax bench/tests dev-depend on scode-languages; absent from the normal graph above.)

## Tests (all on usr1, CARGO_TARGET_DIR=$HOME/cache/w5-syntax-target)
- Counts: scode-syntax unit 9 passed; scode-languages unit 3 passed (incl. ABI assert via LANGUAGE_VERSION/MIN_COMPATIBLE + abi_version + Parser::set_language + 1-token parse); acceptance 13 passed + 1 ignored p95 probe (run separately, passed). Total 25 passed.
- Acceptance covers: golden tokens (fixture tests/fixtures/golden.rs, exact (line,col,kind) list, all kinds within the 8), proptest incremental==full over 100 random edits incl. multi-byte UTF-8 + revision-gap phase (sexp + full tokens), edited() record-only (parse_count), unknown language E_NOT_FOUND, broken-query aspect disable + scanner fallback, fold normalisation (whole-line/dup/crossing) + JSON folds-only, brackets query path + string ancestry, slice-budget progress/concatenation == full, JSON kinds, engine cache/revision/prune/replace, first-line variants.
- Verification: cargo fmt --check OK; cargo test OK; cargo clippy --all-targets -D warnings OK; cargo bench --no-run OK; cargo doc OK via RUSTDOCFLAGS="-D warnings" (cargo 1.100 dropped trailing rustdoc args, so the brief's literal form errors).

## Benches (release profile, usr1 VM; fixtures generated in-crate; divan fastest/slowest/median/mean over 100 samples)
| Bench | Fixture / method | Median (p95 where noted) | Budget | Verdict |
|---|---|---|---|---|
| initial_highlight_1k_lines | generated 1000-line Rust, open+parse+full highlight | 3.222 ms | <= 30 ms | PASS |
| incremental_reparse_1char_1k | generated 1000-line, 1-char insert, 100 positions via with_inputs | median 340 µs; p95 1.56 ms (ignored probe, 500 timed samples, release); max ~12 ms outlier positions | <= 8 ms p95 | PASS |
| fold_query_1k | generated 1000-line Rust | 773 µs (slowest 946 µs run 2) | <= 1 ms | PASS (close) |
| register_pack | rust pack compile (3 queries) + register | 26.21 ms | <= 5 ms/pack | MISS |
| highlight_slice_budget_respected | generated 10k-line, 1 ms budget slice | 906 µs (slowest 928 µs) | within budget, >=1 token | PASS |
| edited_record_only_100 (extra) | 100 edited() calls on 1k doc | 160 µs total | none (O(edits) proof) | - |

## Honest misses and written fallback
- register_pack MISS (26.21 ms vs 5 ms): plain Query::new on the shipped 94-pattern Rust highlights alone measured 17.5 ms here; even a 1-pattern Query::new costs 1.66 ms on this VM (~5 ms floor for 3 queries/pack), and HighlightConfiguration wrapping adds ~2 ms. Fallback: compile only the active pack at startup and lazily compile folds/brackets on first use (050 section 3 already frames startup compile as active-grammar), prune the ~16 punctuation/operator patterns that map to no theme kind, and re-measure on target hardware before gating. JSON pack compile measured ~40 µs, so the miss is Rust-query-specific.
- fold_query_1k passes at 773 µs median but with little headroom on this VM; fallback if it regresses: range-restrict folds() to the viewport (API currently whole-document).
- Incremental max ~12 ms at isolated insert positions (error-recovery parses, ~1-2% of samples); p95 unaffected, no fallback needed unless CI shows p95 drift.
- highlight_slice originally measured 1.006 ms at a 1 ms budget (normalisation after the deadline); fixed by collecting to 90% of budget, now 906 µs median.

## Open questions
- tree-sitter-highlight: HighlightConfiguration is used at pack compile, but its Highlighter iterator is deliberately not used per-slice (it re-parses source internally and cannot honour edited-tree reuse or slice budgets). Keep the ADR-0011 pin for the S1 adapter spike or drop it?
- Dev-cycle syntax->languages (benches/tests only, normal graph clean): accept, or move benches to scode-languages?
- folds() has no viewport-range parameter; brackets scanner fallback does not recognise char literals (ancestry covers the caret position only).
- NSH adapter (scode-native, S1) still to wire EditorTextEdit -> InputEdit and guess(); Document highlight of any range after a full parse covers the guess role.
## Reviewer focus
- document.rs highlight(): budget/first-line semantics, 90% collect reserve, and stale-refusal while edited() edits are pending (callers must reparse first).
- pack.rs capture mapping precedence vs NSH from_scope; golden MAX=Title (shipped @constant and @constructor both match; cursor yields constructor first).
- engine.rs global eviction picks the largest per-doc cache (deterministic approximation, not true global LRU); per-doc LRU order is strict.
- register_pack miss: accept lazy/active-pack compile as follow-up, or narrow the shipped Rust query despite fidelity loss?
- HighlightConfiguration at compile (+~2 ms) vs plain Query::new; keeping the tree-sitter-highlight pin.