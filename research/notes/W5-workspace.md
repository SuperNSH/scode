# W5-workspace — `crates/scode-workspace` report

Status: DONE (local commit, not pushed) · 2026-12-14 · usr1 Linux 6.12 x86_64, AMD EPYC 9634 (6 vCPU), ext4 `$HOME`, rustc 1.100.1. Brief: `research/briefs/W5-workspace.md` (090-workspace-io, SaveWatch.tla, ADR-0008).

## Files
`crates/scode-workspace/{Cargo.toml, benches/workspace_bench.rs}` and `src/{lib,fs,watch,save,backup,encoding,settings,session,trust,ops,storage,test_support}.rs` (+ this report). No other paths touched; `Cargo.lock` regenerated locally but NOT committed (brief's `git add` line names only `crates` + this report).

## Public API summary
- `fs`: `FileSystem` (exact 090 §2 signatures), `LocalFs` (chunked capped reads, atomic temp+fsync+rename, trash dir), `FaultInjectingFs`+`FaultStep`/`FaultAction`, `WriteOptions`/`FsyncPolicy::{FileDir,FileOnly,None}`, `WriteReport`, `hash_bytes`.
- `watch`: `Watcher` (75 ms debouncer-full, `poll`/`recv_timeout`), `FsEvent`/`WatchEvent::{Batch,RescanNeeded}`, pure `coalesce`/`coalesce_with_limit` (≤1000), `IgnoreSet` (defaults + user globs).
- `save`: `DocFileState` (all brief fields + `disk_rev`/`deleted`), `type_edit`/`type_action`, `save`, `external_write[_observed]`, `keep_mine`, `reload[_with_disk_state]`, `deleted_on_disk`, `conflict()->ConflictView`, `assert_invariants()->ScodeResult` (E_INTERNAL, never panics).
- `backup`: `BackupManager::{backup_before_first_write,mark_saved,cleanup_expired,find_newer_backups,restore_backup}` (sidecar meta, injected clock).
- `encoding`: `detect`/`decode`/`Decoded`, `encode`/`encode_checked(allow_lossy)`, `Eol::{Lf,Crlf,Cr,Mixed}`, `detect_eol`/`dominant_eol` (+ proto `EolKind` mapping).
- `settings`: `SettingsStore::{load,load_from_sources,edit,to_json_string,excludes,warnings,unknown_keys}`, `strip_jsonc`; typed layer = `scode_proto::config`.
- `session`: `Session` (schema v2, `migrate`, atomic `save`, corrupt→`.bak`+clean `load`), `TabState`, `SessionStore::prune` (caps 20/50/100).
- `trust`: `TrustStore::{trust,trust_parent_of,revoke,is_trusted,capabilities}` (longest-prefix, canonical paths), `storage::StoragePaths::with_root` ($XDG_DATA_HOME/$HOME default).
- `ops`: `create_file[_optimistic]`/`create_folder_optimistic`+`rollback`, `validate_name`, `validate_rename_target`/`rename_checked`, `delete_file` (trash).

## Dependency direction
Verified `notify-debouncer-full 0.8.0 -> notify ^9.0.0` via `https://crates.io/api/v1/crates/notify-debouncer-full/0.8.0/dependencies`. Normal tree (`cargo tree -p scode-workspace -e normal --prefix none | awk '{print $1}' | sort -u`): bitflags, cfg-if, chardetng, core_detect, encoding_rs, file-id, inotify, inotify-sys, itoa, libc, lock_api, log, memchr, mio, multiversion_no_op, notify, notify-debouncer-full, notify-types, parking_lot, parking_lot_core, proc-macro2, quote, rustc-hash, same-file, scode-proto, scode-workspace, scopeguard, serde, serde_core, serde_derive, serde_json, simdutf8, smallvec, syn, thiserror, thiserror-impl, unicode-ident, walkdir, xxhash-rust, zmij. Forbidden grep (nsh|ropey|scode-doc|tokio|reqwest|hyper): NONE. `serde_json::Value` internal only (settings unknown map private field; session parse/migrate private fns).

## Tests
`cargo test -p scode-workspace`: **60 passed, 0 failed** (incl. SaveWatch `conflict_props` proptest vs naive TLA model + explicit conflict scenario; fault-at-every-step + real child-process abort after temp-write; encoding/EOL matrix with `encode(decode(x))==x` for single-style valid inputs; backup 24 h injected-time; session v1→v2 fixture + corrupt→`.bak`; trust acceptance-7; synthetic coalescing rules + 1 real tempdir watcher create/modify/rename/delete with bounded channel waits). fmt/clippy(`-D warnings`)/bench `--no-run`/rustdoc(`RUSTDOCFLAGS=-D warnings`; brief's `cargo doc … -D warnings` flag form is rejected by this cargo) all pass. No `unwrap`/`expect`/`assert` outside `#[cfg(test)]` (grep-audited; benches clean).

## Benches (Divan, 100 samples/run, 2 runs; fixtures under `$HOME/cache/w5-workspace-bench`)
| name | fixture | median (2 runs) / slowest sample | budget | verdict |
|---|---|---|---|---|
| `save_1mb_ack` | 1 MiB atomic write, fsync file+dir | 4.69–7.64 ms / 21.7 ms (run-1 outlier; run-2 max 8.5 ms) | ≤20 ms | PASS (median) |
| `save_1mb_file_only` | same, file-only fsync (policy control) | 3.85–6.97 ms / 18.1 ms | — | dir-fsync cost ≈0.7–0.8 ms median |
| `detect_encoding_1mb_utf8` | 1 MiB UTF-8 | 40–41 µs / 97 µs | ≤2 ms | PASS |
| `detect_encoding_1mb_utf16le` | 1 MiB text as UTF-16LE ≈2 MiB (sniff samples 2048 pairs) | 1.7 µs / 31 µs | ≤2 ms | PASS |
| `settings_load_jsonc` | small 3-layer JSONC + env | 2.0 µs / 39 µs | ≤1 ms | PASS |
| `session_restore_100_tabs` | 100-tab session JSON load from disk | 94–95 µs / 9.0 ms (run-1 outlier) | ≤100 ms | PASS |
| `watcher_coalesce_batch` | 1000 synthetic events (500 create+modify) | 102–104 µs / 6.7 ms (run-1 outlier) | ≤16 ms | PASS |

No budget missed on median. Divan summary has no p95 column; slowest sample shown as tail proxy.

## Honest misses / gaps (with fallback)
- `.gitignore`/`.ignore`/`.scodeignore` NOT parsed (`ignore` crate deliberately excluded); fallback = `IgnoreSet` names+user globs here, gitignore parity owned by index/search (090 §4).
- `AfterRename` fault and dir-fsync failure return errors AFTER commit (point of no return, documented); fallback = caller reconciles via `WriteReport.hash`/metadata. Real abort leaves one `.scode-tmp-*` stray (test asserts exactly this); no startup sweep yet — future work.
- Mixed-EOL inputs do not byte-roundtrip (dominant style on save, per §7). Short invalid samples may decode via a guessed single-byte encoding instead of lossy UTF-8 (chardetng 1.0 exposes no confidence; threshold approximated by its windows-1252 fallback rule).
- Backup wiring is caller-sequenced (`backup_before_first_write`→save→`mark_saved`); `DocFileState::save` keeps the brief signature with no backup hook. Wider §16 settings keys are preserved raw, not typed. Watcher overflow path tested synthetically only (no forced OS overflow); `add_path` lazy-add not integration-tested. Linux/ext4 only — Windows/macOS rename/dir-fsync semantics unverified.

## Open questions
Should `scode-native` wiring auto-backup inside save? Add a startup `.scode-tmp-*` sweep? Is per-window `state.json` vs per-workspace `sessions/<hash>.json` the final split (both supported via `StoragePaths`)?

## Reviewer focus
`fs::write_atomic_impl` (hook points, symlink canonical target, AfterRename semantics); `watch::translate` unpaired-rename mapping + coalesce rename-chain rules; `save` clean-external-write consent fidelity vs TLA and unconditional `reload` deviation; `settings` whole-layer revert on validation failure.