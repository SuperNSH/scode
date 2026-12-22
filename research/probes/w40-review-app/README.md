# w40-review-app probe

Independent audit probe for research/notes/w40-review-app.md. Path-depends only on workspace crates; fixtures and storage under $TMPDIR ($HOME/cache/tmp). Zero comments by design; check names in the code are the specification.

Build and run (one command each):

    cargo build --release --offline --manifest-path research/probes/w40-review-app/probe/Cargo.toml
    $CARGO_TARGET_DIR/release/w40-review-app-probe

Expected at HEAD: 12 FAIL lines (the audited defects) and PASS on controls (settings atomicity, converters error arms, list_dir hidden/default ignores, missing-is-not-found, streamed==batch with dirty doc). Full log: logs/probe-head.txt.

Red-proof logs (pre-fix first-parent worktrees, now removed): logs/red-w31-parent.txt, logs/red-w31-pollunit-parent.txt, logs/red-w31b-*.txt, logs/red-w32a-parent.txt, logs/red-w32b-parent.txt. Guard logs: logs/guards-*.txt, logs/fuzz-seed*.txt (operation-model harness copied from $HOME/cache/w32-fuzz to $HOME/cache/w40-fuzz, path deps repointed to this tree, seeds 20261215 and 777001).
