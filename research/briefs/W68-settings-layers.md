# W68 — settings layers + per-workspace LSP configuration + user recipe discovery (closes parity rows 060-34, 090-26)

| | |
|---|---|
| Status | active |
| Owner | w68-settings agent (orchestrator t5g) |
| Last updated | 2026-12-17 |
| Depends on | `docs/prd/030-architecture.md` §settings (lines 216-222), `docs/prd/090-workspace-io.md` §9, §11, §16, `docs/prd/060-lsp.md` §8 (lines 190-200, 260-275), `research/notes/w67-parity.md` rows 060-34 / 090-26, `crates/scode-app/src/intel.rs` (W32 G13 settings) |

## Spec (verified, cited)
- Precedence: defaults < user `<config>/settings.json` (JSONC) < `<workspace>/.vscode/settings.json`
  (read-only compat, P1) < `<workspace>/.scode/settings.json` < env (debug).
- Validation on load and edit; unknown keys preserved with a warning; type errors → default + surfaced.
- Live apply: settings watcher → typed snapshot → subscribers; apply within 100 ms (debounce included).
- Per workspace in `settings.json`: LSP `command`, `args`, `env`, `initializationOptions`, `disabled`, `trace`,
  language → server id mapping (`docs/prd/060-lsp.md:195`).
- Untrusted workspace (090 §11): settings read, dangerous keys ignored (no spawn, no args/env/commands from
  workspace layers); auto-save to outside workspace off.
- Recipes: built-in embedded → user `<config>/lsp/<id>.json`; same-id replaces built-in (060:267).

## Rows
| row | change | must keep / red-first |
|---|---|---|
| W68-01 | `SettingsLayers` loader in core: read + merge the four layers with the precedence above; JSONC; unknown keys preserved (reported in `SettingsReport.warnings`); type errors fall back to default and are reported | red-first: a workspace value overrides user; compat `.vscode` beats user but loses to `.scode`; env debug wins |
| W68-02 | `EffectiveSettings` distinguishes source per key (`SettingOrigin::{Default,User,Compat,Workspace,Env}`) — needed for per-key scope chips and reset | test: origin per key for all five layers |
| W68-03 | Trust gating: for an untrusted workspace the compat+workspace layers are **read but dangerous keys ignored** (LSP command/args/env/initializationOptions/trace, language→server mapping, anything that spawns or executes); the report lists ignored keys | test: untrusted workspace settings with `lsp.rust.command=/bin/sh` → spawn uses the built-in recipe, report says ignored; trusted → used |
| W68-04 | Live apply: watcher on the three files (user, compat, workspace) → re-merge → `SettingsChanged` event with the effective snapshot, within 100 ms of the write (debounce included) | test: write workspace file → event ≤ 100 ms (assert on a 1 s bound in tests; measure and quote) |
| W68-05 | LSP per-workspace config: `command` resolved as recipes are (PATH + common dirs, never a shell), `args`/`env`/`initializationOptions`/`trace` override the recipe, `disabled: true` removes it, `languages.<lang>` remaps; consent sheet shows a workspace-configured command (060:273 "show it in the consent sheet") | tests: override reaches the mock server's argv/env/init; disabled → no spawn + status item; remap → other server; consent event carries the source (`Workspace`) |
| W68-06 | User recipe directory discovery `<config>/lsp/*.json` on init and on watcher change; same-id replaces built-in; invalid file → `E_PARSE` status, other recipes unaffected | test: drop a file, replace built-in, invalid file tolerated |
| W68-07 | `reset_setting(key)` writes to the layer the key currently comes from (or deletes the override); `SettingsDiff` event for the UI | test: reset a workspace-overridden key → origin becomes User |
| W68-08 | Session/trust: layers re-merged when trust changes (ignored keys become live after Trust; revocation immediate — restarts LSP per 090 §11) | test: trust → spawn uses workspace command; revoke → built-in again |

## Verification
Crate tests (+ `--ignored` real rust-analyzer: workspace `args` reach the real server), clippy, fmt, whole
workspace at the HEAD total + new, 0 failed. Update the two parity rows in `research/notes/w68-settings.md`
(IMPLEMENTED with symbols + tests).

## Rules
- Worktree `../scode-wt-w68-settings` on `opt/w68-settings` from `feat/root-core` HEAD.
- `export TMPDIR=$HOME/cache/tmp CARGO_TARGET_DIR=$HOME/cache/w68-settings-target PATH=$HOME/.cargo/bin:$HOME/.local/bin:$HOME/.bun/bin:$PATH` in every shell; wait for >= 3 GiB free before cargo; `CARGO_BUILD_JOBS=3`; never two cargo builds at once; never `/tmp`.
- No `docs/` or `specs/` edits. No subagents. `#![forbid(unsafe_code)]`, `#![deny(missing_docs)]`, no panics on public input, `ScodeResult<T>`.

## Deliverable
`research/notes/w68-settings.md`. Commit on `opt/w68-settings`; then exactly:
`hc send t5g 'w68-settings: DONE <n_rows>/<n_reverted> <headline>'`.
