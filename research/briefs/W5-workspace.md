# Brief W5-workspace — `crates/scode-workspace`

Worktree: `/home/thragg/nsh/scode-wt-w5-workspace` (branch `opt/w5-workspace`).
Scope: `crates/scode-workspace/**` only (+ report `research/notes/W5-workspace.md`).

## Environment (headless VM "usr1")
- `export PATH="$HOME/.cargo/bin:$HOME/.local/bin:$PATH"` in every shell (cargo and hc live there).
- **Private target dir, never `/tmp`** (small tmpfs): `export CARGO_TARGET_DIR=$HOME/cache/w5-workspace-target` for every cargo command. Bench files go under `$HOME/cache`, not `/tmp`.
- `references/` clones live ONLY in the main checkout at `/home/thragg/nsh/scode/references/<name>` (gitignored, absent in your worktree). Use absolute paths. Authoritative crate sources are under `~/.cargo/registry/src/*/<crate>-<version>/`.

## Hard rules (AGENTS.md + docs/project-structure.md §3)
- Scope: ONLY `crates/scode-workspace/**` plus your report. Never touch root `Cargo.toml`, other crates, `docs/`, `specs/`, `references/`, or git state other than the one commit named below.
- Dependencies: use `<name>.workspace = true` for every pin in root `Cargo.toml` `[workspace.dependencies]`. If a needed crate is NOT listed there, or a listed pin is wrong, STOP and report with the crates.io citation (`https://crates.io/api/v1/crates/<name>`); do not add or change a version silently.
- Crate-level attribute `forbid(unsafe_code)` and `deny(missing_docs)` in `src/lib.rs`; document every public item.
- Public APIs return `scode_proto::ScodeResult<T>` (`ScodeError` with stable codes) for every fallible operation; NO panic on any public input (no `unwrap`/`expect`/`assert`/`panic!` outside `#[cfg(test)]`); no arithmetic that can overflow on `usize`/`u64` on file sizes/mtimes.
- Dependency direction: `cargo tree -p scode-workspace -e normal --prefix none | awk '{print $1}' | sort -u` must contain none of: nsh, ropey, scode-doc, tokio, reqwest/hyper/any network crate. `serde_json::Value` never appears in the public API (internal only).
- Performance: every budget needs a Divan bench (`crates/scode-workspace/benches/workspace_bench.rs`, `harness = false`), a measured number, and a written fallback if missed. Never invent a number.
- Verification (all must pass before reporting):
  ```sh
  cargo fmt -p scode-workspace && cargo fmt -p scode-workspace -- --check
  cargo test -p scode-workspace
  cargo clippy -p scode-workspace --all-targets -- -D warnings
  cargo bench -p scode-workspace --no-run
  cargo doc -p scode-workspace --no-deps -D warnings
  ```

## Skills to read first (absolute paths; also installed under ~/.config/opencode/skills/)
- /home/thragg/nsh/scode/references/hmziqrs-ai/languages/rust/rust-embedded-storage/SKILL.md (fsync/durability semantics: file vs dir fsync, rename atomicity — cite it for the write policy)
- /home/thragg/nsh/scode/references/hmziqrs-ai/languages/rust/rust-fast-path-equivalence/SKILL.md (SaveWatch state machine vs its reference model)
- /home/thragg/nsh/scode/references/hmziqrs-ai/languages/rust/rust-superopt/SKILL.md (bench-first)
- /home/thragg/nsh/scode/references/hmziqrs-ai/coding/test-quality-guardrails/SKILL.md

## Required reading
- `docs/prd/090-workspace-io.md` in full (§2 FileSystem trait — implement exactly that signature; §3 watcher; §6 save/conflicts; §7 encoding/EOL; §8 file ops; §9 settings; §10 session; §11 trust; §13 budgets; §14 failure modes; §15 acceptance; §16 settings keys).
- `specs/tla/SaveWatch.tla` + `specs/tla/README.md` traceability (`Save`/`ExternalWrite` -> `scode_workspace::save`, `watcher`; property test `conflict_props`). TLC is green at MaxRev=4 (932/283 states, 2026-12-14).
- `docs/adr/0008-state-storage.md` (JSON state first; atomic writes; corrupt -> `.bak`, start clean; caps 20 recents / 100 sessions / 50 search entries). `docs/prd/030-architecture.md` §8 (config layers) and §9 (storage layout under `$XDG_DATA_HOME/scode`).
- `/home/thragg/nsh/scode/references/nsh/crates/nsh-base/src/editor/buffer.rs` lines 1–12 (the Editor normalises CRLF/CR to LF on input — your EOL detection produces the style to save back).
- `docs/prd/110-security.md` (canonicalisation; trust gating: no LSP spawn / extension / auto-save outside workspace in untrusted folders).

## Dependencies (all `workspace = true`)
`scode-proto`, `notify`, `notify-debouncer-full`, `chardetng`, `encoding_rs`, `serde`, `serde_json` (internal only), `parking_lot`. Dev: `tempfile`, `assert_fs`, `proptest`, `divan`. **Verify via `https://crates.io/api/v1/crates/notify-debouncer-full/0.8.0/dependencies` that it depends on `notify ^9`** (else STOP and report). No network, no `trash`/`open`/`dirs` crates: v1 headless "trash" is a per-user directory `<state>/trash/` (`remove(path, trash=true)` moves there with a timestamped name; document as v1 behaviour). Storage root: `$XDG_DATA_HOME` or `$HOME/.local/share/scode`, overridable via `StoragePaths::with_root` for tests.

## Contract
- `fs.rs`: `pub trait FileSystem: Send + Sync` with EXACTLY the 090 §2 methods (`read(path, max)`, `write_atomic(path, bytes, opts) -> WriteReport`, `metadata`, `read_dir`, `create_dir_all`, `rename`, `remove(path, trash)`); `LocalFs` (temp file in the same dir, fsync file + dir by default via `WriteOptions { fsync: FileDir | FileOnly | None }`, rename; preserve permissions; never truncate the target first; reads chunked 1–4 MB, capped by `max` -> `E_UNSUPPORTED`-style "too large" error); `pub struct FaultInjectingFs` (test support: fail/abort at a named step — BeforeWrite, AfterTempWrite, AfterFsync, BeforeRename, AfterRename). Errors: `E_IO`/`E_NOT_FOUND`/`E_PERMISSION`/`E_CONFLICT`/`E_UNSUPPORTED`, message carries path + OS error code.
- `watch.rs`: `Watcher` over `notify-debouncer-full`: 75 ms debounce from the FIRST event; coalescing rules §3 (create+delete -> drop; delete+create -> modified; rename pairs collapsed when ids match); ignore set (`.git .hg .svn node_modules target .nsh` + user excludes from settings; `.gitignore` files are NOT parsed here — the `ignore` crate is not your dependency; document the gap); overflow -> `WatchEvent::RescanNeeded`; output batches `Vec<FsEvent { kind, path, old_path }>` <= 1k (larger -> summarised + rescan); one watcher per root; lazy subdirectory add.
- `save.rs`: the SaveWatch machine as `pub struct DocFileState { path, mirror_rev, saved_rev, disk_mtime, disk_hash, dirty, base_rev, conflict, consented, last_overwrote, last_consented }` with actions named after the spec: `Type`, `Save(&dyn FileSystem, bytes) -> ScodeResult<WriteReport>` (records `last_overwrote = disk_rev != base_rev`, `last_consented = consented`), `ExternalWrite { dirty }` (Dirty/Clean variants), `KeepMine`, `Reload`; `assert_invariants()` checking SavedNotAhead / ConflictVisible / NoUnconsentedOverwrite exactly as written; `conflict() -> ConflictView` (Clean reload / ChangedOnDisk / DeletedOnDisk).
- `backup.rs`: rolling one-per-doc backup under `backups/` written BEFORE the first write of a dirty doc; removed after a successful save + 24 h (timestamp in name); `find_newer_backups()` at startup.
- `encoding.rs`: `detect(bytes) -> Encoding { Utf8, Utf8Bom, Utf16Le, Utf16Be, Latin1, Guessed }` (BOM -> UTF-8 validity on a sample -> chardetng with a confidence threshold -> Latin-1); `decode(bytes) -> Decoded { text, encoding, lossy, bom }` (invalid -> U+FFFD, `lossy=true`); `Eol { Lf, Crlf, Cr, Mixed }`; `encode(&Decoded, eol) -> Vec<u8>` restoring BOM + chosen EOL; saving a lossy doc requires explicit `allow_lossy` else `E_ENCODING`.
- `settings.rs`: JSONC reader (strip `//`, `/* */`, trailing commas — in-crate, no new dep), layered per 030 §8 (defaults < user < `.vscode` read-only < `.scode` < env `SCODE__SECTION__KEY`), unknown keys preserved with one warning each, type errors -> default + warning, validation on load and edit. Reuse `scode_proto::config` types for the typed layer.
- `session.rs`: per-window and per-workspace state (§10) with `schema_version`, `migrate()` from the previous version (test it), atomic write, corrupt -> rename `.bak` + clean + notice.
- `trust.rs`: store per canonical workspace path; trusted / parent-prefix ("Trust parent" -> subfolders trusted, longest prefix wins), `revoke()` immediate, `is_trusted(path)`; a `Capabilities` struct derived from trust (lsp, extensions, tasks, autosave_outside_workspace) — acceptance 7.
- `ops.rs`: new file/folder (optimistic + rollback), rename validation (no path separators, OS reserved names, canonicalised target inside root), delete -> trash.

## Budgets (090 §13) — Divan `benches/workspace_bench.rs` (files under `$HOME/cache`)
| bench | budget |
|---|---|
| `save_1mb_ack` (write_atomic 1 MiB incl. fsync file+dir) | <= 20 ms |
| `detect_encoding_1mb_utf8` / `_utf16le` | <= 2 ms |
| `settings_load_jsonc` | <= 1 ms |
| `session_restore_100_tabs` | <= 100 ms |
| `watcher_coalesce_batch` (1k synthetic events -> coalescing only) | <= 16 ms |
Record the fsync policy cost (file+dir vs file only) separately in the report.

## Correctness (090 §15)
1. **kill -9 during save leaves the original intact**: with `FaultInjectingFs` aborting at EVERY step, after each abort the target still has the old bytes and no stray temp file (or a documented `.scode-tmp-*` left only after the rename step). If cheap, also a real `abort()` in a child test process for the AfterTempWrite step (test-binary-as-child pattern).
2. SaveWatch proptest `conflict_props` (random action sequences vs a naive reference model; all three invariants after every step) + the explicit scenario: external write while dirty -> conflict visible; KeepMine then Save overwrites with consent recorded; Reload resets.
3. Encoding/EOL matrix: UTF-8, UTF-8 BOM, UTF-16 LE/BE (incl. surrogate pairs), Latin-1, invalid bytes -> lossy; LF/CRLF/CR/mixed -> dominant; `encode(decode(x)) == x` for every valid input.
4. Backup: written before first write, removed 24 h after save (inject time), newer-than-file backup detected at startup.
5. Session migration test (v1 -> v2 fixture), corrupt file -> `.bak` + clean.
6. Trust gating test (acceptance 7): untrusted -> every capability false.
7. Watcher: coalescing rules unit-tested with synthetic events; one real tempdir integration test (create/modify/rename/delete -> expected batch; bounded wait, no sleep loops).
8. No network crates in `cargo tree` (grep).

## Deliver
1. Report `research/notes/W5-workspace.md` (<= 70 lines): files, public API summary, dependency-direction output, test counts, bench table (name, fixture, median/p95, budget, verdict), honest misses with the written fallback, open questions, reviewer focus.
2. Commit on your worktree branch (DO NOT push): `git add crates research/notes/W5-workspace.md && git commit -m "feat(scode-workspace): <summary>"`.
3. Notify: `hc send t5g 'w5-workspace: DONE <one-line summary with the key budget numbers>'` (or `w5-workspace: BLOCKED <reason>`).
Do NOT start subagents.
