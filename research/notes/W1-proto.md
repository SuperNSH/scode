# W1-proto report — `crates/scode-proto`

| Status | Done (2026-12-14) |
|---|---|
| Owner | W1-proto worker |
| Depends on | `research/briefs/W1-proto.md`; `docs/project-structure.md` §2–§3; `docs/prd/030-architecture.md` §4, §7, §8; `docs/prd/100-performance.md` §4, §7 |

## Files changed (only `crates/scode-proto/` + this report)
- `src/lib.rs` — `#![forbid(unsafe_code)]`, `#![deny(missing_docs)]`; all types re-exported at crate root.
- `src/id.rs` — `DocId` (`doc:<n>`), `Revision` (`r<n>`, `ZERO`/`next`/`is_newer_than`), `RequestId`.
- `src/position.rs` — `ByteOffset`/`Utf16Offset`, `ByteRange`/`Utf16Range`, `LineCol`/`LineColRange`/`LineColByte`, `EolKind`.
- `src/edit.rs` — `TextEdit`/`ByteEdit`, `ChangeOrigin`, `EditList`/`ByteEditList`, `DocDelta`, `coalesce_edits`.
- `src/error.rs` — 11-code `ErrorCode`, `ScodeError` (+`source` JSON key), `ScodeResult`.
- `src/config.rs` — `DocumentConfig`/`EditorConfig`/`WorkspaceConfig` + granular `*Patch` types and `merge_override`.
- `tests/proto_props.rs` — 14 proptest properties + exact-code/emoji integration tests (public API only).
- `benches/proto_bench.rs` — 6 divan benches. Crate `Cargo.toml` unchanged (deps already matched the brief).

## Semantics fixed where the brief left a choice
- Ranges are half-open `[start, end)`: `contains(end)` is false, adjacent ranges do not overlap, empty/inverted ranges overlap nothing.
- Range and config validation failures are `E_PARSE`; `DocDelta::validate_monotonic` (backwards or stuck revision) is `E_CONFLICT`.
- `coalesce_edits` (crate-root free fn; also `DocDelta::coalesce_edits`/`coalesce`) merges only well-ordered adjacent pairs; invalid pairs are left untouched, never panics.
- `WorkspaceConfigPatch { document: Option<DocumentConfigPatch>, editor: Option<EditorConfigPatch>, schema_version }`; full configs convert via `From`/`from_sections`.
- `ErrorCode` serializes to its stable string (`E_IO`…); `ScodeError::source_id` serializes as `source` (030 §7).
- `EolKind::as_str` returns the actual sequence (`\n`/`\r\n`/`\r`); `Mixed` falls back to `\n`, `name()` returns `lf`/`crlf`/`cr`/`mixed`. `RequestId` displays as `req:<n>`.

## Verification (usr1, rustc 1.100.1, 2026-12-14)
| Command | Result |
|---|---|
| `cargo fmt -p scode-proto` (+ `-- --check`) | clean |
| `cargo test -p scode-proto` | 41 unit + 16 integration passed, 0 failed (0 doc-tests) |
| `cargo clippy -p scode-proto --all-targets -- -D warnings` | clean |
| `cargo bench -p scode-proto --no-run` | builds |
| `cargo tree -p scode-proto -e normal` | only serde/smallvec/thiserror; grep `nsh|tree-sitter|tokio|serde_json`: no matches* |
*Raw-tree grep also matches the root line via the repo path `.../nsh/...`; in the all-targets tree `serde_json` appears only under `[dev-dependencies]`.

## Bench run (`cargo bench -p scode-proto`, divan medians, Linux x86_64, AMD EPYC 9634)
| Bench | median |
|---|---|
| `range_validation` | 1.735 ns |
| `text_edit_new_len_utf16` | 21.86 ns |
| `doc_delta_single_edit` | 39.48 ns |
| `doc_delta_multi_edit` | 91.28 ns |
| `config_merge` | 7.782 ns |
| `json_round_trip_doc_delta` | 560.7 ns |

Gate note: `docs/START-HERE.md` currently says `Approved: no`; this crate was implemented on the explicit W1-proto user brief for this scope only.
No commits/pushes, no subagents. No manual edits outside scope (cargo may have refreshed the pre-existing untracked `Cargo.lock` during verification).
