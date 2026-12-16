# w49-review-coords probe

Independent attack probe for the W47 lazy `DocCoords` change (merge `1de2068`).
Sections: A retained-snapshot isolation after a narrow `apply_edit`; B installed-coords
poisoning after a rejected `did_change` plus a successful-delta contrast; C exhaustive
single-edit sweep (4590 cases) and multi-edit/undo sweeps over CRLF/CR/CJK/emoji/exotic
texts with the full cache warmed before every edit, checked against a naive oracle
(byte/UTF-16/line-col/line-col-byte conversions, batches with error prefixes, line
starts, exotic count); D CRLF/CR/LF at every filler length 0..6000 plus multi-byte
prefixes (26,003 cases, rope chunk boundaries); E retained snapshot read from three
threads while narrow edits toggle on the main thread; F full-send flush and
max-changes collapse paths.

Rerun:

```sh
export PATH="$HOME/.cargo/bin:$HOME/.local/bin:$HOME/.bun/bin:$PATH"
export TMPDIR=$HOME/cache/tmp
export CARGO_TARGET_DIR=$HOME/cache/w49-review-coords-target
export CARGO_BUILD_JOBS=3
cargo run --release --manifest-path research/probes/w49-review-coords/Cargo.toml
```

`results.txt` is the captured stdout of the run cited in
`research/notes/w49-review-coords.md`.