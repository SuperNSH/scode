# Project structure and crate contracts

| | |
|---|---|
| Status | Draft (target layout; nothing scaffolded yet) |
| Depends on | [030](prd/030-architecture.md), [ADR-0003](adr/0003-rust-tsx-split.md) |
| Owns | Repo tree, crate graph, dependency rules, build commands |

## 1. Tree

```text
scode/
├─ nsh.json                     # mixed app: TSX entry, dependencies, window, updater
├─ nsh.lock                     # committed
├─ tsconfig.json                # extends ./.nsh/tsconfig.json
├─ App.tsx                      # entry: mount(<Window id="main">…)
├─ src/                         # TSX UI (see 080)
├─ ext/scode-native/            # nshm: only crate that depends on nsh-core/nsh-base
│  ├─ Cargo.toml
│  └─ src/{lib,lsp,workspace,search,index,settings,editors}.rs
├─ crates/
│  ├─ scode-proto/              # ids, ranges, UTF-16, errors, DTOs
│  ├─ scode-doc/                # shadow doc (ropey), imara-diff, line index, UTF-16
│  ├─ scode-index/              # FileIndex trait + fff wrapper + ignore fallback
│  ├─ scode-search/             # grep-searcher/grep-regex + ast-grep structural
│  ├─ scode-syntax/             # tree-sitter 0.28 + tree-sitter-highlight + packs
│  ├─ scode-lsp/                # client, transport, router, sync, positions
│  ├─ scode-workspace/          # fs, watcher, encoding, config, session, backup
│  ├─ scode-ext/                # wasm host, ABI, capabilities (M4)
│  ├─ scode-languages/          # packs/ (grammar + queries + pack.toml)
│  └─ scode-bench/              # divan/criterion benches + fixtures
├─ tests/                       # integration, UI (nsh test), golden, fixtures
├─ fuzz/                        # cargo-fuzz targets
├─ benchmarks/                  # harness, results schema, scripts
├─ specs/tla/                   # TLA+ modules + cfg + run script
├─ docs/                        # this PRD set
├─ references/                  # gitignored shallow clones
└─ .github/workflows/           # CI
```

## 2. Crate graph

```mermaid
graph LR
  UI[src TSX] --> NAT[ext/scode-native]
  NAT --> DOC[scode-doc]
  NAT --> IDX[scode-index]
  NAT --> SRCH[scode-search]
  NAT --> SYN[scode-syntax]
  NAT --> LSP[scode-lsp]
  NAT --> WS[scode-workspace]
  NAT -.M4.-> EXT[scode-ext]
  SRCH --> DOC
  SRCH --> SYN
  SRCH --> IDX
  LSP --> DOC
  IDX --> PROTO[scode-proto]
  DOC --> PROTO
  WS --> PROTO
  EXT --> PROTO
  LANG[scode-languages] --> SYN
```

| Crate | Public API (sketch) | Depends | Bench |
|---|---|---|---|
| `scode-proto` | `DocId`, `Revision`, `TextRange`, `TextEdit`, `ScodeError`, config schema | serde, smallvec | serialization, conversions |
| `scode-doc` | `ShadowDoc::{observe, apply_local, resync, snapshot, delta}`, `diff` | proto, ropey (=1.6.1), imara-diff (=0.2.0) | diff, line index, UTF-16 |
| `scode-index` | `FileIndex::{open, wait_ready, search_paths, watch, record_open, stats, reset_persistent, close}` | proto, fff-search (=0.12.0), ignore (=0.4.35) | query p50/p95, index build, RSS |
| `scode-search` | `TextQuery`, `StructuralQuery`, `MatchSink`, `CancelToken` | doc, syntax, index, grep-searcher (=0.1.18), grep-regex (=0.1.15), regex (=1.13.2), memchr (=2.8.4), ignore (=0.4.35), nucleo-matcher (=0.3.1, M2) | search, ast-grep, fuzzy palette |
| `scode-syntax` | `Highlighter`, `Pack`, grammar registry, query cache | proto, tree-sitter (=0.28.0), tree-sitter-highlight (=0.28.0) | parse, query, tokens; no NSH types |
| `scode-lsp` | `Client::{start, request, notify, shutdown}`, `Router` | proto, doc, async-lsp (=0.2.4), lsp-types (=0.95.1), tokio | framing, positions, mock RTT |
| `scode-workspace` | `FileSystem`, `Watcher`, `Settings`, `Session`, `Backup` | proto | save, watch, encode |
| `scode-ext` | `Manifest`, `Host`, `Capability`, `Limits` | proto, wasmtime (=50.0.4), wasmtime-wasi (=50.0.4) | cold start, RPC, limits |
| `scode-languages` | `packs() -> &[Pack]` | syntax | pack load |
| `scode-native` | nshm `#[native_module("scode-native")]` exports | all + nsh, rust-i18n (=4.2.4) | — |

## 3. Dependency rules (CI-enforced)

1. `scode-doc`, `scode-proto` are leaves: no tree-sitter, tokio, nsh, serde_json in public API.
2. `scode-index` may depend on fff; no other crate depends on fff directly.
3. `scode-search` uses `scode-index` and `scode-syntax`, never the reverse.
4. Only `ext/scode-native` depends on `nsh-core`/`nsh-base`.
5. No cycle; `cargo-deny` bans duplicate major versions and unapproved licenses.
6. `#![forbid(unsafe_code)]` everywhere except `scode-ext` (wasmtime glue) and audited FFI; every
   `unsafe` block has a `// SAFETY:` comment and a test.
7. Core crates never read the network. `scode-workspace` owns user-file I/O; `scode-index` owns its own LMDB cache; no other core writes user files.
8. Public items documented (`#![deny(missing_docs)]` on proto/doc/index/lsp/workspace).

## 4. Feature flags

| Flag | Crate | Effect |
|---|---|---|
| `pack-rust`, `pack-typescript`, … | `scode-languages` | include a grammar (default all P0) |
| `ext-host` | `scode-native` | build the extension host path (M4) |
| `fuzz` | test crates | expose arbitrary impls |
| `zlob` | `scode-index` (via fff) | SIMD glob fast path (needs Zig; off by default) |

Release builds enable all P0 packs. No feature flag changes correctness; only content/optional
subsystems.

## 5. NSH wiring (scode-native)

```rust
#[native_module("scode-native")]
fn native(registry: &mut Registry) {
    registry
        .module::<WorkspaceApi>()
        .module::<SearchApi>()
        .module::<IndexApi>()
        .module::<LspApi>()
        .class::<LspSession>()
        .setup(|| languages::register_all());  // scode-native adapter: nsh register_* + scode-syntax
}
```

- Methods taking `cx: &mut ModuleCx` return Promises to TSX; sync methods stay < 1 ms.
- Every exported call has a `catch_unwind` guard mapping panics to `E_INTERNAL`.
- Types crossing the boundary are `#[derive(JsObject)]` DTOs; no `serde_json::Value` in cores.
- Generated `.nsh/types/scode-native.d.ts` is the TS contract; doc comments flow through.

## 6. Build and dev commands

```sh
nsh run --target macos            # dev app (hot reload for TSX)
nsh run --target linux
cargo test --workspace            # cores + native (no window)
cargo clippy --workspace -- -D warnings
nsh test                          # headless UI
nsh check                         # TS + cargo check + type generation
nsh package --target macos --sign ...
cargo bench -p scode-doc -p scode-index -p scode-search
./tools/tla/run.sh                # TLC on specs
```

## 7. Adding a crate

1. Write the PRD section and ADR if it changes a boundary.
2. `cargo new crates/scode-x --lib`; add to workspace; set lints and `#![forbid(unsafe_code)]`.
3. Add to the graph in §2 and dependency rules; update CI matrix.
4. Add benches with a fixture and a baseline JSON; add to `benchmarks/README.md`.
5. Expose to TSX only if needed, through `scode-native`; otherwise keep internal.

## 8. Adding a language pack

1. Add `crates/scode-languages/packs/<id>/` with `pack.toml` + queries.
2. Pin the grammar crate; add a feature flag if size matters.
3. Golden token test + 100-edit incremental test; add to LSP recipes if a server exists.
4. Update the supported-languages list in the product scope.

## 9. Versioning

- App semver; host API semver independent (extensions target ranges).
- Workspace crates versioned together (`0.x`) until 1.0; public API changes noted in ADRs.
- `nsh.lock` and `Cargo.lock` committed; release builds `--locked`.
