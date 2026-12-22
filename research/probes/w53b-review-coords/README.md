# w53b-review-coords probe

Independent attack probe for the W50 copy-on-write line cache (`be44985`) on the lazy
`DocCoords`. Every correctness section checks conversions against a naive oracle that
owns its tables (CRLF / CR-only / exotic / CJK / emoji at line edges); cost sections
report allocations (global counting allocator), `line_cache_computations` deltas and
nanoseconds.

Sections (run one with `cargo run --release -- <G,H,H6,I1,I2,I3,J,J2,K,L>`):

- G `DocumentSync` path: 401 retained `Arc<DocCoords>` generations over 400 narrow
  edits (CRLF<->CR, emoji, marker toggles) while three threads convert random
  positions against every generation; `compare_all` on all 401 at the end.
- H unshared (in-place) survivors: entry retag + shift (H1), memo shift (H2), memo on
  a touched / preceding line (H3), wide edit leaves survivors for the old snapshot
  (H4), clone path after mixed epochs (H5); H6 two threads `apply_edit` the same
  parent (barrier, 20,000 attempts) looking for epoch aliasing.
- I1 shrink->grow cycles 100k lines <-> 4 lines x4 with a live-bytes bound proxy;
  I2 retained 100k-line holder + tiny current snapshot sharing one state; I3 narrow
  `apply_edit` cost vs warm entries, in-place vs inner-clone (clone) path.
- J `DocumentSync` edge sweep (22 texts x every boundary pair x 9 replacements,
  10,395 cases, 3 edits each) with every generation retained (mixed in-place + clone
  paths); J2 the same with only the previous generation retained (pure in-place).
- K undo batches: multi-edit delta + inverse batch, single edit + undo, adjacent
  pair coalesced by `did_change`; every generation compared.
- L `did_change` cost with no holder / `Arc<DocCoords>` holder / inner-clone holder
  (allocs, bytes, median ns) and the retained-holder ping-pong recompute rate.

Rerun:

```sh
export PATH="$HOME/.cargo/bin:$HOME/.local/bin:$HOME/.bun/bin:$PATH"
export TMPDIR=$HOME/cache/tmp
export CARGO_TARGET_DIR=$HOME/cache/w53b-review-coords-target
export CARGO_BUILD_JOBS=3
cargo run --release --manifest-path research/probes/w53b-review-coords/Cargo.toml
```

`results.txt` is the captured stdout of the run cited in
`research/notes/w53b-review-coords.md`, followed by the W49 probe re-run on HEAD
(`research/probes/w49-review-coords`, same environment).
