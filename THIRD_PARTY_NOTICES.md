# Third-party notices

scode adopts core logic from the vetted reference repositories listed below. Policy (Decision 71,
`docs/ARCHITECTURE-EXTENSIONS.md` §9): **MIT / Apache-2.0 only**; original license headers are preserved on
adapted files; one row per adapted component. Verify a license before adding a row (`references/` is a
gitignored shallow clone; cite the license file you read).

| Component | Source repo (`references/<name>`) | Source path | License | Used in | Adapted (date / wave) |
|---|---|---|---|---|---|
| Image header guard (idea: read ≤ 64 KiB header, `imagesize` type + dimensions, size/pixel guard before any decode; no code copied) | `references/comonad` (HEAD `ff8833b`) | `ext/comonad-native/src/images.rs` (`HEADER_BYTES = 64 * 1024`, `info()`, `format_of()`); license file read: `references/comonad/LICENSE` ("MIT License, Copyright (c) 2026 Yinghai Zhao") | MIT | `crates/scode-app/src/classify.rs` | idea / W89 WS1 (2026-12-22) |
| No-replay supervision rule | VeloFiles (`LICENSE`: MIT, (c) 2026 shixiaozhong) | `ext/plugin-process/src/pool.rs:216` ("Never replay a request"), `protocol.rs` (`framed-v1` length caps, seq echo) | MIT | `crates/scode-service/src/supervisor.rs` (`request`/`fault`: one structured error per waiter, never re-sent), `src/frame.rs` (length caps validated before allocation) | idea — 2026-12-22 / W92; no code copied |
| Sticky quarantine | darkline (`LICENSE-MIT`: MIT, (c) 2026 Anomaly; `LICENSE-APACHE`) | `crates/plugins/src/instance.rs:51-57` (`stop(fault)` keeps the fault until an explicit re-enable) | MIT OR Apache-2.0 | `crates/scode-service/src/supervisor.rs` (`fault` → `ServiceState::Quarantined`, `release_quarantine`) | idea — 2026-12-22 / W92; no code copied |
| `catch_unwind` → same-id error reply | OwlCommander (`LICENSE`: MIT, (c) 2026 OwlCommander contributors) | `app/crates/owl-bridge/src/server.rs:266-282` (`respond_guarded`) | MIT | `crates/scode-service/src/child.rs` (`run_on`: panic in dispatch → `E_INTERNAL` reply with the request id), `src/supervisor.rs` (`reader_main`) | idea — 2026-12-22 / W92; no code copied |
