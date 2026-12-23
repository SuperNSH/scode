# Third-party notices

scode adopts core logic from the vetted reference repositories listed below. Policy (Decision 71,
`docs/ARCHITECTURE-EXTENSIONS.md` §9): **MIT / Apache-2.0 only**; original license headers are preserved on
adapted files; one row per adapted component. Verify a license before adding a row (`references/` is a
gitignored shallow clone; cite the license file you read).

| Component | Source repo (`references/<name>`) | Source path | License | Used in | Adapted (date / wave) |
|---|---|---|---|---|---|
| Vim keymap (Normal, Insert, Replace, Visual, Command-line modes, motions, operators, registers, marks, macros, jump list, Ex commands, `:s///c`, sentences, tag objects) | `nsvim` (huacnlee/nsvim @ 1d2f612, v0.2.7; MIT `LICENSE` read: "MIT License", Copyright (c) 2026 The editor authors (https://github.com/bjarneo/editor), Copyright (c) 2026 Jason Lee and the nsvim contributors) | `crates/editor-core/src/editor.rs`, `vim/{mod,motion,normal,ops,visual,insert,replace,cmdline,cmds,ex,options,confirm,tags,sentence,system}.rs`, `vim/{tests,more_tests,visual_tests,ex_tests,audit_tests}.rs` | MIT | `crates/scode-vim/src/{key,state,engine,motion,normal,operator,visual,insert,replace,cmdline,cmds,ex,options,confirm,tags,sentence,system}.rs`, `crates/scode-vim/tests/*` | 2026-12-22 / WS5a (code; SPDX headers preserved per file, char indices rewritten to UTF-8 byte offsets over `VimDoc`; app actions became `VimAction::Ex`) |
| Vim-magic regular expression engine (`/`, `:s`, `:g`) | `nsvim` (MIT, as above) | `crates/editor-core/src/vim/regex.rs` | MIT | `crates/scode-vim/src/regex.rs` | 2026-12-22 / WS5a (code; literal fast path and `nomagic` added) |
| Tree-sitter text objects and motions (`af` `if` `ac` `ic` `aa` `ia` `a/` `i/`, `]f` `[f` `]c` `[c`), go-to-symbol list, per-language node-kind tables | `nsvim` (MIT, as above) | `crates/editor-core/src/syntax/{objects,symbols,langs}.rs` | MIT | `crates/scode-vim/src/{objects,langs}.rs` | 2026-12-22 / WS5a (code; walks `scode_syntax::Document::visit_tree` instead of nsvim's thread-local parse cache; `Lang::language()` and the 23 grammar deps dropped) |
