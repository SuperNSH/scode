# W29 — `w29-xcut` = `w29-xcut`: cross-cutting build profile, dependency features and code-profile audit (pi agent)

Depends on: common rules; root `Cargo.toml` (`[workspace.dependencies]`, `[profile.*]`), every
`crates/*/Cargo.toml`, `docs/prd/030-architecture.md` (release profile, bridge `catch_unwind` → panics must
unwind), `docs/prd/100-performance.md`, `crates/scode-bench/src/{main,scenarios,audit}.rs` (the harness),
`research/notes/ROOT-CORE-SUMMARY.md` §numbers. You MUST use your own target dir `$HOME/cache/w29-xcut-target`
(you change flags); pre-warm it once with `cargo build --release --workspace --all-targets`.

1. **Profile experiments**, each measured with `cargo run --release -p scode-bench -- --all --audit` (report
   the full 18-row table per experiment, same box state, ≥2 runs, p50 compared): baseline (`lto=thin`,
   `codegen-units=1`); `lto=fat`; `-C target-cpu=x86-64-v3` (AVX2 — an owner decision for shipped binaries:
   say what CPUs it excludes); PGO if `llvm-profdata`/`llvm-cov` are available (`rustup component list
   --installed`; try `rustup component add llvm-tools-preview` — if no network, record the error and stop);
   `panic=` must stay `unwind` (confirm why from PRD 030 and say what `abort` would gain if it were allowed).
2. **Dependency features**: for every entry in `[workspace.dependencies]`: `default-features = false`? which
   features are on and why (cite the pin notes in `research/dependency-pin-check.md`); `tokio` features
   (reject `full`), `serde`/`serde_json` (`float_roundtrip` was enabled for harness hygiene: measure what it
   costs on `lsp_diagnostics_5k` and whether the harness needs it at all), `notify` rc features, `tree-sitter`
   features, `ropey` (`simd` on stable: what does it enable — read ropey 1.6.1's Cargo.toml in
   `~/.cargo/registry`), `fff-search` features (zlob off), `smallvec` features. Any feature that adds code to
   a hot path or compile time: measure, then DO/NO.
3. **Code-profile checklist across all crates** (grep-driven; measure only where a hot path is implicated):
   default-hasher `HashMap` on hot paths; `format!`/`to_string()`/`PathBuf::join` in hot loops; `String`
   clones of paths per event; `Vec` without `with_capacity` on measured paths; large `clone()`s; lock
   contention; **polling loops and timer wake-ups** (`thread::sleep`, `recv_timeout` ticks, stats TTL): build a
   probe that opens a project with the watcher + LSP running and counts voluntary context switches over 10 s
   idle — an IDE must idle at ≈ 0 wake-ups/s; `Box<dyn Error>` churn; missing `#[inline]` on small cross-crate
   fns (inspect one crate's `--emit=asm`/`cargo asm` only if time allows).
4. **Startup**: process start → `register_all` → `open_project` (100k warm index) ready; which PRD 100 budget
   applies (or none — then propose one line for the owner).
5. **For the owner**: one line per decision (target-cpu floor, LTO, PGO in release builds, feature trims).
