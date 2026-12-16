# w48-review-app probe

Independent re-audit probe for research/notes/w48-review-app.md. It re-runs the w45-review-app checks (W40 regressions and W45 attacks on the pre-W46 tree) against HEAD, plus w48 extensions in src/extended.rs: read-only episodes across watcher/folder/delete paths, shared-document attacks (nonexistent-file EOL, open-over-existing dedup, save_as/rename sharing, watcher resync, set_eol/reopen via sink, pending drain on find/save, multi-batch highlight differential, CR-only highlight, close unsubscribe), EOL Guessed BE/UTF8-BOM variants, deep nested gitignore and .ignore precedence, streamed-search terminal events on refused delete / blocked SaveAll close / revoke+cancel / sibling project close, and trust non-grant on shared open and ordinary ops. A second mode probes scode-lsp Client::rename after a prepareRename false answer.

Build and run (from repo root):

    export PATH="$HOME/.cargo/bin:$HOME/.local/bin:$HOME/.bun/bin:$PATH"
    export TMPDIR=$HOME/cache/tmp
    export CARGO_TARGET_DIR=$HOME/cache/w48-review-app-target
    export CARGO_BUILD_JOBS=4
    cargo build --release --offline --manifest-path research/probes/w48-review-app/probe/Cargo.toml
    $CARGO_TARGET_DIR/release/w48-review-app-probe
    $CARGO_TARGET_DIR/release/w48-review-app-probe prepfalse-rename

Exit code 1 when any check FAILs; FAIL lines are the findings evidence, PASS lines are controls and confirmed closures. Full logs: logs/probe-head.txt, logs/probe-prepfalse.txt.