# Dependency pin check (crates.io, 2026-12-14)

Verification of every pin in ADR-0011/0012 and the PRD tables against the crates.io API.
Three audit pins were wrong and are corrected in the docs:

| Crate | ADR pin | Exists | Key features / note |
|---|---|---|---|
| `fff-search` | `=0.12.0` | yes | `ripgrep` yes; **no `gitoxide` feature in 0.12.0** (`default` includes `libgit2`). Use `default-features=false, features=["ripgrep"]`; Git status deferred. |
| `ropey` | `=1.6.1` | yes | `simd`, `cr_lines` exist; 2.0 is beta. |
| `imara-diff` | `=0.2.0` | yes | latest 0.2.0. |
| `tree-sitter` | `=0.27.3` | yes | **0.28.0 is not published** (audit read a dev checkout). Use 0.27.3, default features. |
| `tree-sitter-highlight` | `=0.27.3` | yes | match tree-sitter. |
| `grep-searcher` | `=0.1.18` | yes | latest. |
| `grep-regex` | `=0.1.15` | yes | latest. |
| `regex` | `=1.13.2` | yes | latest. |
| `memchr` | `=2.8.4` | yes | latest. |
| `ignore` | `=0.4.35` | yes | latest. |
| `async-lsp` | `=0.2.4` | yes | features are `omni-trait`, `tracing`, `stdio`, `client-monitor`, `forward`; **no `tokio` feature** — `tokio` is a separate dependency. |
| `lsp-types` | `=0.95.1` | yes | async-lsp requires 0.95.0 → resolves 0.95.1; latest is 0.97. |
| `wasmtime` | `=50.0.4` | yes | component-model/cranelift/runtime/cache/anyhow/parallel-compilation/std exist; 52 is RC. |
| `wasmtime-wasi` | `=50.0.4` | yes | `p2` exists. |
| `rust-i18n` | `=4.2.4` | yes | latest. |
| `nucleo-matcher` | `=0.3.1` (M2) | yes | latest; MPL-2.0. |
| `gpui-fast` | indirect 0.1.22/0.1.23 | yes | both published; unify before spike. |

Method: `GET https://crates.io/api/v1/crates/<name>`; version list + per-version feature map.
Re-run before the scaffold and on every pin bump. Any missing pin blocks `cargo add`; do not
"fix" it by trusting a Git checkout version.

Resolution check (usr1, 2026-12-14): a throwaway crate with these exact pins and features ran
`cargo metadata` successfully (`METADATA_OK`, 5,282 package entries; 87 crates downloaded).
`cargo tree -e features -i gix` finds no gix; `fff-grep` is transitive via `fff-search`'s
`ripgrep` feature and is not used directly. No `libgit2` package resolved.