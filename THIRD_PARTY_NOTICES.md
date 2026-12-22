# Third-party notices

scode adopts core logic from the vetted reference repositories listed below. Policy (Decision 71,
`docs/ARCHITECTURE-EXTENSIONS.md` §9): **MIT / Apache-2.0 only**; original license headers are preserved on
adapted files; one row per adapted component. Verify a license before adding a row (`references/` is a
gitignored shallow clone; cite the license file you read).

| Component | Source repo (`references/<name>`) | Source path | License | Used in | Adapted (date / wave) |
|---|---|---|---|---|---|
| Image header guard (idea: read ≤ 64 KiB header, `imagesize` type + dimensions, size/pixel guard before any decode; no code copied) | `references/comonad` (HEAD `ff8833b`) | `ext/comonad-native/src/images.rs` (`HEADER_BYTES = 64 * 1024`, `info()`, `format_of()`); license file read: `references/comonad/LICENSE` ("MIT License, Copyright (c) 2026 Yinghai Zhao") | MIT | `crates/scode-app/src/classify.rs` | idea / W89 WS1 (2026-12-22) |
