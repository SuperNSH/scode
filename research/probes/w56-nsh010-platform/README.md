# W56 w56-nsh010-platform probes

Static, read-only evidence for `research/notes/w56-nsh010-platform.md` against
`/home/thragg/cache/nsh-010` at `v0.10.0` (`138a434c0`), diffed from `d972f1e`.
No checkout was modified; no builds or new measurements were run (no performance
numbers are claimed here; PR-reported numbers in commit messages were not reproduced).

All shell commands used the required header:
```sh
export PATH="$HOME/.cargo/bin:$HOME/.local/bin:$HOME/.bun/bin:$PATH"
export TMPDIR=$HOME/cache/tmp
```

Files:
- `git-log.txt` — `git -C /home/thragg/cache/nsh-010 log --oneline d972f1e..v0.10.0` (224 commits).
- `docs-diff-1.patch` — diffs for api-naming, rust-classes, sandbox, signed-packages,
  tooling (plus unchanged docs verified by `git diff --name-only`: rust-modules,
  repository-map, workflow, reactive-components, extensions, dock, data-table).
- `docs-diff-2.patch` — diffs for commands, components, diff, editor, js-modules,
  performance, scrolling-and-lists.
- `code-diff-macros-value.patch` — `crates/nsh-core/src/element/value.rs` and
  `crates/nsh-macros/**` diffs (`#5588`, `#6024`, `#6155`, `#6300`, `#6180`).
- `reactive-diff.patch` — reactive/resource diffs for `#6257`/`#6307`.
- `testing-diff.patch` — `nsh-testing` module/driver/screen/run diffs.

Key commits inspected with `git -C /home/thragg/cache/nsh-010 show ...`:
`9f93167ba` (#5588), `05a8db32d` (#6024), `bc07fcdc8` (#6155), `191c7427f` (#6300),
`3a0365e93` (#6298), `143d97fe5` (#6257), `b93c58461` (#6307), `02e3774c9` (#6246),
`48d0e803a` (#6179), `24c902c32` (#6079), `e25b9d9fa` (#6140), `2b84d4ffb` (#6306),
`1579b529a` (#6119), `d35b65590` (#6202), `5cac54be1` (#6114), `65e77b4b7` (#5609),
`479fe9922` (#6154), `03e3b8c8f` (#6259).
`CHANGELOG.md` does not exist at the tag (release commit `292a3489f`).
