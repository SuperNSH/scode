# W68 — w68-settings: settings layers + per-workspace LSP configuration + user recipe discovery

| | |
|---|---|
| Status | complete — 8/8 rows implemented |
| Owner | w68-settings (orchestrator t5g) |
| Last updated | 2026-12-18 |
| Depends on | `research/briefs/W68-settings-layers.md`, `docs/prd/030-architecture.md` §8, `docs/prd/090-workspace-io.md` §9/§11/§16, `docs/prd/060-lsp.md` §8/§10/§13, `research/notes/w67-parity.md` rows 060-34 / 090-26 |

Method: worktree `/home/thragg/nsh/scode-wt-w68-settings` on `opt/w68-settings` from `feat/root-core` HEAD `685430a`; every shell exported `TMPDIR=$HOME/cache/tmp CARGO_TARGET_DIR=$HOME/cache/w68-settings-target CARGO_BUILD_JOBS=3` and `PATH=$HOME/.cargo/bin:$HOME/.local/bin:$HOME/.bun/bin:$PATH`; no `/tmp`; sequential cargo runs only; no docs/specs edits.

## Rows

| row | change | tests | result / guards |
|---|---|---|---|
| **W68-01** | `SettingsLayers` loader in `crates/scode-workspace/src/settings.rs` (`load`, `load_with_env`, `from_sources`, `merge`, `merge_with_trust`) reads user `<config>/settings.json`, compat `<ws>/.vscode/settings.json`, workspace `<ws>/.scode/settings.json`, and debug env `SCODE__SECTION__KEY`; JSONC via `strip_jsonc`; unknown keys deep-merged/preserved and warned; typed errors fall back to default and warn; `SettingsReport.warnings` | `crates/scode-workspace/src/settings.rs::w68_01_settings_layers_precedence_jsonc_unknown_and_type_errors`; `crates/scode-app/tests/w68_settings.rs::w68_01_workspace_overrides_user_and_compat_order` | Pre-fix red probe: `left: 2 right: 8` (workspace .scode ignored; App only loaded user+env). After: user 2, compat 3, workspace 8, env 5 precedence verified; type error falls to default 4 with warning. |
| **W68-02** | `SettingOrigin::{Default,User,Compat,Workspace,Env}`; `EffectiveSettings::origin(key)/origins()/value_json()/unknown_json()`; App `effective_settings()`, `settings_for(project)`, `settings_layers()` | `settings.rs::w68_02_origin_per_key_for_all_five_layers`; `w68_settings.rs::w68_02_app_origin_all_layers` | All five origins verified per key for known and dotted unknown keys; scoped chips/reset have per-key source. |
| **W68-03** | Untrusted gating in `EffectiveSettings::apply_text_layer`/`filter_untrusted_layer`: compat+workspace layers read but dangerous keys ignored; `SettingsReport.ignored_keys` (+ `ignored` alias) lists leaf paths | `settings.rs::w68_03_untrusted_ignores_dangerous_workspace_keys`; `w68_settings.rs::w68_03_untrusted_ignores_workspace_lsp_command_report_and_trust_applies_it` | Untrusted `lsp.rust.command=/bin/sh` ignored and reported; safe `editor.tab_size` still applies; trusted origin Workspace + command becomes live. |
| **W68-04** | Settings watchers in `crates/scode-app/src/intel.rs`: `spawn_config_watcher` (user + `<config>/lsp`), `start_project_settings_watcher` (compat + workspace), 50 ms debounce, hub wake, re-merge → `SettingsChanged` + `SettingsDiff`; re-merge recomputes recipes/consents and marks LSP restart | `w68_settings.rs::w68_04_watcher_three_files_within_budget` | Pre-fix red: timed out waiting for `SettingsChanged` (only `FileChanged` events). After: all three files deliver within the 1 s test bound; measured max watched-apply latency **63.7 ms** debug build (debounce included) < 100 ms budget. |
| **W68-05** | Per-workspace LSP overrides in `compute_effective_recipes`/`parse_override`/`build_lsp_root`: command (PATH + common dirs, no shell), args, env override, initializationOptions, trace; disabled keeps status item "disabled" and blocks spawn; `languages.<lang>` remaps (`Recipes::set_language_mapping`); command origin → `AppEvent::LspConsent` + `App::lsp_consents`; `Recipe.trace` → `$/setTrace` in `crates/scode-lsp/src/server.rs` | `w68_settings.rs::w68_05_workspace_lsp_overrides_reach_server_and_consent`, `w68_05_disabled_recipe_no_spawn_and_status_item`, `w68_05_language_remap_routes_to_other_server` | Mock server record proves workspace command/args wrapper argv, env value `W68_ENV_VALUE=from-workspace`, `initializationOptions {"w68":true}`, `$/setTrace value=verbose`, consent source `Workspace`; disabled spawns nothing and status detail "disabled"; remap spawns mock-b not mock-a. |
| **W68-06** | User recipe directory `<config>/lsp/*.json`: `StoragePaths::lsp_dir()`/`config_dir()`, `discover_user_recipes` on init/open/query/watcher; same-id upsert replaces built-in; invalid file → `RecipeFileStatus` `E_PARSE` + `RecipeError` event + report warning, other recipes unaffected | `w68_settings.rs::w68_06_user_recipe_directory_replaces_builtin_and_invalid_tolerated`, `w68_06_recipe_directory_watcher_reports_invalid_file`; `App::lsp_recipe_status` | Pre-fix red: user recipe directory not discovered (only builtins listed). After: user `rust-analyzer` recipe replaced builtin and spawned mock; invalid file `E_PARSE` while valid recipe spawned; watcher reported dropped invalid file. |
| **W68-07** | `App::reset_setting(key)` deletes override from current origin layer (workspace/user); `crates/scode-workspace/src/settings.rs::layer_file_set` nested JSONC edit helper; `AppEvent::SettingsDiff { diffs: Vec<SettingDiff> }` emitted on reset/update/watcher | `settings.rs::w68_07_layer_file_set_set_and_delete_nested`; `w68_settings.rs::w68_07_reset_setting_workspace_override_reveals_user_and_settings_diff` | Workspace override reset deletes only that key from `.scode/settings.json`; origin becomes `User`, value falls to 2, `SettingsDiff` carries key + after_origin User; second reset deletes user key → `Default` 4. |
| **W68-08** | Trust transitions in `project.rs` (`open_project`, `trust`, `revoke_trust`) re-merge layers; ignored keys become live on trust, dangerous keys ignored immediately on revoke; clients restart/stop via `poll_events` pending restart handling; consents recomputed | `w68_settings.rs::w68_03_*`, `w68_08_trust_changes_remerge_layers_and_restart_lsp` | Untrusted keeps baseline mock command; trust spawns workspace wrapper with `--trust-marker` and effective recipe workspace command; revoke stops client (`capabilities.lsp=false`), report lists ignored key, origin Default, recipe falls back to baseline command, completion returns `E_PERMISSION`. |

## Verification

- Red-first transcript (pre-fix HEAD, existing API): `w68_01_workspace_overrides_user_and_compat_order` failed `left: 2 right: 8`; `w68_04_watcher_emits_settings_changed` failed `timed out waiting for SettingsChanged`; `w68_06_user_recipe_directory_discovered` failed `user recipe directory not discovered` (builtins only).
- `cargo test -p scode-workspace settings::`: 16 passed / 0 failed (includes 4 new unit tests).
- `cargo test -p scode-app --test w68_settings -- --test-threads=1`: 12 passed / 0 failed / 1 ignored.
- `cargo test -p scode-app --test w68_settings w68_real_rust_analyzer_workspace_args_reach_server -- --ignored --nocapture`: 1 passed (real `rust-analyzer 1.100.1`; workspace `--log-file <path> --no-log-buffering` args produced the log file).
- `cargo clippy -p scode-workspace -p scode-lsp -p scode-app --all-targets -- -D warnings`: clean (and full workspace clippy below).
- `cargo fmt --all -- --check`: clean.
- Whole workspace `cargo test --workspace --no-fail-fast`: **975 passed / 0 failed / 8 ignored** (HEAD baseline total 959 passed / 0 failed / 7 ignored + 16 passed / 1 ignored new = 17 new test items; log `$HOME/cache/w68-settings-target/w68-full-test2.log`).
- `cargo clippy --workspace --all-targets -- -D warnings`: clean.
- No `docs/` or `specs/` edits.

## Parity rows closed (updated)

| row | status | evidence | tests |
|---|---|---|---|
| 060-34 | IMPLEMENTED | per-workspace settings `lsp.<builder>` command/args/env/initializationOptions/disabled/trace + `lsp.languages.<lang>`; user recipe directory `<config>/lsp/*.json` discovery/replace/parse status; consent event source Workspace (`crates/scode-workspace/src/settings.rs:285`, `:302`, `:839`, `crates/scode-app/src/intel.rs:212`, `:453`, `crates/scode-app/src/types.rs:755`) | `crates/scode-app/tests/w68_settings.rs::w68_05_workspace_lsp_overrides_reach_server_and_consent`, `w68_05_disabled_recipe_no_spawn_and_status_item`, `w68_05_language_remap_routes_to_other_server`, `w68_06_user_recipe_directory_replaces_builtin_and_invalid_tolerated`, `w68_06_recipe_directory_watcher_reports_invalid_file`, ignored `w68_real_rust_analyzer_workspace_args_reach_server` |
| 090-26 | IMPLEMENTED | App composes all four layers + live 3-file watcher ≤100 ms with `SettingsChanged`/`SettingsDiff`, trust-gated dangerous keys + `SettingsReport.ignored_keys`, per-key `SettingOrigin`, `reset_setting` (`crates/scode-app/src/intel.rs:643`, `:729`, `:799`, `:1106`, `crates/scode-workspace/src/settings.rs:285`, `:316`, `:839`) | `w68_settings.rs::w68_01_*`, `w68_02_*`, `w68_03_*`, `w68_04_*`, `w68_07_*`, `w68_08_*`; `settings.rs::w68_01_*`, `w68_02_*`, `w68_03_*`, `w68_07_*` |

## Owner notes / deviations

- OD-2 resolution: `<config>` is the storage root (`StoragePaths::root()` / new `config_dir()`, `lsp_dir() = root/lsp`), matching the existing user settings path; no separate XDG_CONFIG_HOME root added.
- W68-08 "revoke → built-in again": revocation stops the LSP client per existing W15-H1/090 §11 contract (untrusted spawns nothing); effective recipes/consents immediately revert to baseline/built-in and report lists ignored keys. Re-granting trust re-enables workspace live keys.
- W68-06 invalid recipe status is exposed through `App::lsp_recipe_status()` (`RecipeFileStatus { ok:false, error: ScodeError(E_PARSE) }`), `AppEvent::RecipeError`, and `settings_report().warnings`.

## Disagreements / evidence notes

- Watcher applies at measured 63.7 ms max in debug (50 ms settings watcher debounce + 2 ms poll cadence); tests assert the brief's 1 s bound.
- No UI-only rows were touched; `AppEvent::LspConsent`, `SettingsDiff`, `RecipeError`, `EffectiveSettings`, `SettingsReport`, `SettingOrigin` are headless types for the TSX bridge.
