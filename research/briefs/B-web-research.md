# Track B — external research (worker brief)

You are a research worker. Write exactly one file: `research/web-research.md`. No code changes.

## Method
Run 30+ web searches with **varied wording** for each topic (at least 3 phrasings per topic), plus direct reads of primary sources (papers, docs, benchmarks). Keep a query log with dates. Prefer primary sources; mark blog claims as such.

## Topics (cover all)
1. Text buffer data structures: rope vs piece table vs gap buffer; real benchmarks (ropey, xi-rope, zed rope, VS Code piece tree); editing traces (josephg/editing-traces); memory/GC behavior.
2. Incremental parsing: tree-sitter costs, grammar loading, query performance, highlight invalidation, tree-sitter Rust rewrite by ast-grep.
3. LSP client engineering: async runtimes, framing, cancellation, debounce, partial sync pitfalls, multi-server routing, capability negotiation.
4. Extension isolation: out-of-process JS (VS Code/Bun), WASM/WASI (Zed, Lapce, Extism), capability sandboxing, cold start, IPC overhead numbers.
5. Rendering: GPU text pipelines, glyph atlases, shaping (HarfBuzz/CoreText/DirectWrite/Pango), Skia Paragraph, GPUI text, damage tracking, 120Hz budgets, IME.
6. Latency and startup budgets: keystroke-to-paint, open-file, startup, memory; published numbers from Zed/Lapce/VSCode/RSCode; measurement methodology.
7. Benchmark harnesses in Rust: criterion vs divan, iai-callgrind, tracing, dhat, cargo-flamegraph; how to keep benchmarks stable in CI.
8. Collaboration/CRDT only as a future hook; what to reserve in the API without paying now.

## Output structure (aim 500–800 lines)
1. Findings by topic, each claim with URL + date + "measured/claimed".
2. Numbers table (metric, value, source, conditions).
3. Disagreements: where sources conflict, with the strongest evidence.
4. Recommended defaults for scode, each with a fallback.
5. Query log (grouped, deduplicated).
6. Reading list ranked by value.

## Quality bar
- No unsourced numbers. Do not average conflicting numbers; report both.
- Link exact sections where possible, not only home pages.
- Call out stale advice (pre-2024) explicitly.

