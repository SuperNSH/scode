# w45-review-app probe

Independent re-audit probe for research/notes/w45-review-app.md. Path-depends only on workspace crates; fixtures and storage under TMPDIR ($HOME/cache/tmp). Check names in the code are the specification; zero comments by design.

Build and run (from repo root):

    export PATH="$HOME/.cargo/bin:$HOME/.local/bin:$HOME/.bun/bin:$PATH"
    export TMPDIR=$HOME/cache/tmp
    export CARGO_TARGET_DIR=$HOME/cache/w45-review-app-target
    export CARGO_BUILD_JOBS=4
    cargo build --release --offline --manifest-path research/probes/w45-review-app/probe/Cargo.toml
    $CARGO_TARGET_DIR/release/w45-review-app-probe

Exit code 1 when any check FAILs; FAIL lines are the findings evidence, PASS lines are controls and confirmed closures. Full log: logs/probe-head.txt.

Red-proof logs: logs/red-w44-4040ce2.txt (13 W44 tests on 4040ce2 first-parent-plus-test), logs/red-w31-pollunit-parent.txt (reworked poll test on W31 first parent 8d8977f). Guard logs: logs/guards-*.txt.
