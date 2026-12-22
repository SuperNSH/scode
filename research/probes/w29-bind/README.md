
# w29-bind probes

All commands need the common env header first (PATH with cargo/local/bun, TMPDIR=$HOME/cache/tmp,
CARGO_BUILD_JOBS=4; never /tmp). Load was >3 during most runs: p95 values are untrusted, p50/min are the
cited numbers. Box: 6 vCPU EPYC, ~11 GiB RAM total, sibling agents building concurrently.

## spike/ — real nshm bridge (scode-native)

Wraps a subset of scode-app, no logic, DTO mirrors in native/src/lib.rs. Path deps are relative to the
repo root from this probe copy (../../../../../... from spike/native). In the original scratch copy at
$HOME/cache/w29-bind/spike they were absolute; same source otherwise.

- Type contract (verified here):  cd spike && nsh check
  Generates spike/.nsh/types/scode-native.d.ts (not copied; regenerate). Needs a root tsconfig.json
  extending ./.nsh/tsconfig.json (error captured in notes if absent).
- Headless TSX smoke as written for the real tool:
  python3 make-fixture.py && cd spike && nsh test --release -v
  PASSED 4/4 on attempt 6 with 8.8 GiB RAM available (nsh-test-pass.log). Five earlier attempts
  died building nsh-base/nsh-core/fff-search under sibling load at 2-3 GiB available
  (nsh-test-failures.txt) — rerun on a quieter box if it fails that way. Stock runner profile:
  nsh-* packages opt0+debug, all other packages opt3 (generated workspace), so its timings are
  mixed-profile; the all-opt3 numbers are the --release cargo test below.
- Executed here (debug profile; spike/native/Cargo.toml sets [profile.dev] debug=false and
  debug=false for nsh-base/nsh-core/nsh-engine/nsh-testing/nsh-bundler/nsh-js packages so the huge
  crates fit RAM — disclosed deviation, scratch only):
  python3 make-fixture.py
  cd spike/native && CARGO_TARGET_DIR=$HOME/cache/w29-bind-target cargo test --offline --test bridge -- --nocapture
  Output captured in bridge-test-debug.log (W29BRIDGE line). Release variant (all opt3) also
  executed and passed: cargo test --release --offline --test bridge -- --nocapture
  (bridge-test-release.log; pingSync p50 0.0002 ms, pingAsync p50 0.0076 ms).

## dto-probe/ — exact JsObject failures

cargo check (nsh-core path dep). Expected: 30 errors, quoted in dto-probe/errors.log. Reproduce:
cd dto-probe && cargo check --offline (needs the nsh lockfile copied in for oxc-free graph; the
probe itself only needs nsh-core, copy references/nsh/Cargo.lock if resolution fails offline).

## classify/ — direct release measurements + JSON conformance + serialized D1

cd classify && CARGO_TARGET_DIR=$HOME/cache/perf-shared cargo build --release --offline &&
$CARGO_TARGET_DIR/release/w29-bind-classify
Prints JSONRT (16 scode-proto types PASS, 2^53+1 f64 lossy=true) and CLASSIFY lines (see output.log,
which is the run with the SERD1 serialized-layer D1: total_ops_ms=28.562 including index wait).

## Fixture

make-fixture.py writes $HOME/cache/w29-bind/fixture: src/{main,lib}.rs, data.json, perf/big.rs
(10,000 lines, 248,890 bytes). Spike App.tsx/App.test.tsx hard-code that absolute path (spike only).
