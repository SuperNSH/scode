use crate::App;
use crate::features::{apply_plan_locked, cancel_wait, not_found, wait_ready};
use crate::state::{AppState, SearchStream, SearchStreamMsg};
use crate::types::{
    AppEvent, CancelSignal, CompletedResult, DocHandle, EditOrigin, LspConsentInfo, PendingRequest,
    PrepareRename, ProjectHandle, RawCompleted, RecipeFileStatus, RecipeInfo, RenameOpts,
    RenameOutcome, SearchHandle, SettingDiff, Settings, SettingsPatch,
};
use crate::{canon, persist_session_locked};
use scode_lsp::features::PlannedOp;
use scode_lsp::router::{Recipe, Recipes};
use scode_proto::{
    EolKind, ErrorCode, LineCol, RequestId, Revision, ScodeError, ScodeResult, Utf16Range,
};
use scode_search::{FileMatch, MatchSink, TextQuery};
use scode_workspace::{
    EffectiveSettings, Encoding, Eol, FileSystem, FsEvent, FsEventKind, SettingOrigin,
    SettingsLayers, SettingsReport, SettingsSources, StoragePaths, WatchEvent, hash_bytes,
    layer_file_set,
};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Weak, mpsc};
use std::time::Duration;

struct Registration<T> {
    pending: PendingRequest<T>,
    tx: mpsc::Sender<ScodeResult<T>>,
    flag: Arc<CancelSignal>,
}

fn register<T>(app: &App, doc: DocHandle, rev: Revision) -> Registration<T> {
    let id = {
        let mut state = app.state.lock();
        let id = RequestId::new(state.next_request);
        state.next_request = state.next_request.saturating_add(1);
        id
    };
    let flag = Arc::new(CancelSignal::new());
    app.hub.register_cancel(id, doc, flag.clone());
    let (tx, rx) = mpsc::channel();
    Registration {
        pending: PendingRequest::with_hub(id, doc, rev, rx, Some(app.hub.clone())),
        tx,
        flag,
    }
}

fn parse_detail(message: String) -> ScodeError {
    ScodeError::new(ErrorCode::Parse, message.clone()).with_detail(message)
}

fn ensure_detail(error: ScodeError) -> ScodeError {
    if error.detail.is_none() {
        let message = error.message.clone();
        error.with_detail(message)
    } else {
        error
    }
}

pub(crate) fn encoding_from_label(label: &str) -> Option<Encoding> {
    match label.to_ascii_lowercase().as_str() {
        "auto" | "utf8" | "utf-8" => Some(Encoding::Utf8),
        "utf8bom" | "utf-8bom" => Some(Encoding::Utf8Bom),
        "utf16le" | "utf-16le" => Some(Encoding::Utf16Le),
        "utf16be" | "utf-16be" => Some(Encoding::Utf16Be),
        "latin1" | "iso-8859-1" => Some(Encoding::Latin1),
        _ => None,
    }
}

pub(crate) fn eol_from_label(label: &str) -> Eol {
    match label.to_ascii_lowercase().as_str() {
        "crlf" => Eol::Crlf,
        "cr" => Eol::Cr,
        _ => Eol::Lf,
    }
}

fn effective_value(effective: &EffectiveSettings, dotted: &str) -> Option<serde_json::Value> {
    effective
        .value_json(dotted)
        .and_then(|json| serde_json::from_str(&json).ok())
}

fn effective_string_list(effective: &EffectiveSettings, dotted: &str) -> Vec<String> {
    match effective_value(effective, dotted) {
        Some(serde_json::Value::Array(items)) => items
            .iter()
            .filter_map(|item| item.as_str().map(|s| s.to_string()))
            .collect(),
        _ => Vec::new(),
    }
}

pub(crate) fn settings_from_effective(effective: &EffectiveSettings) -> Settings {
    let editor = &effective.config().editor;
    let default_eol = match editor.default_eol {
        EolKind::Lf => "lf",
        EolKind::CrLf => "crlf",
        EolKind::Cr => "cr",
        EolKind::Mixed => "mixed",
    };
    let files_encoding = effective_value(effective, "files.encoding")
        .and_then(|v| v.as_str().map(|s| s.to_string()))
        .filter(|label| encoding_from_label(label).is_some())
        .unwrap_or_else(|| "auto".to_string());
    let lsp_enabled = effective_value(effective, "lsp.enabled")
        .and_then(|v| v.as_bool())
        .unwrap_or(true);
    Settings {
        tab_size: u32::from(editor.tab_size),
        insert_spaces: editor.insert_spaces,
        default_eol: default_eol.to_string(),
        files_encoding,
        files_exclude: effective_string_list(effective, "files.exclude"),
        search_exclude: effective_string_list(effective, "search.exclude"),
        lsp_enabled,
    }
}

pub(crate) fn settings_file_path(paths: &StoragePaths) -> PathBuf {
    paths.root().join("settings.json")
}

fn process_env_pairs() -> Vec<(String, String)> {
    std::env::vars_os()
        .filter_map(|(key, value)| {
            let key = key.to_string_lossy().into_owned();
            key.starts_with("SCODE__")
                .then(|| (key, value.to_string_lossy().into_owned()))
        })
        .collect()
}

fn read_text_layer(fs: &dyn FileSystem, path: &Path) -> Option<String> {
    fs.read(path, 4 * 1024 * 1024)
        .ok()
        .map(|bytes| String::from_utf8_lossy(bytes.as_slice()).into_owned())
}

fn layers_for_root(
    fs: &dyn FileSystem,
    paths: &StoragePaths,
    root: Option<&Path>,
    env: Vec<(String, String)>,
) -> SettingsLayers {
    let user_path = settings_file_path(paths);
    match root {
        Some(root) => match SettingsLayers::load_with_env(fs, &user_path, root, env.clone()) {
            Ok(layers) => layers,
            Err(_) => SettingsLayers::from_sources(&SettingsSources {
                user: read_text_layer(fs, &user_path),
                vscode: None,
                scode: None,
                env,
            }),
        },
        None => SettingsLayers::from_sources(&SettingsSources {
            user: read_text_layer(fs, &user_path),
            vscode: None,
            scode: None,
            env,
        }),
    }
}

pub(crate) fn load_app_settings(
    fs: &dyn FileSystem,
    paths: &StoragePaths,
) -> (SettingsLayers, EffectiveSettings, Arc<Settings>) {
    let layers = layers_for_root(fs, paths, None, process_env_pairs());
    let effective = layers.merge();
    let settings = Arc::new(settings_from_effective(&effective));
    (layers, effective, settings)
}

fn parse_recipe_documents(text: &str) -> Result<Vec<Recipe>, String> {
    let stripped = scode_workspace::strip_jsonc(text);
    let value: serde_json::Value =
        serde_json::from_str(&stripped).map_err(|e| format!("invalid JSON: {e}"))?;
    let items: Vec<serde_json::Value> = match &value {
        serde_json::Value::Array(items) => items.clone(),
        serde_json::Value::Object(map) => match map.get("recipes") {
            Some(serde_json::Value::Array(items)) => items.clone(),
            Some(_) => return Err("\"recipes\" must be an array".to_string()),
            None => vec![value.clone()],
        },
        other => return Err(format!("expected recipe object or array, got {other}")),
    };
    if items.is_empty() {
        return Err("recipe file contains no recipes".to_string());
    }
    let mut out = Vec::new();
    for item in items {
        let recipe: Recipe =
            serde_json::from_value(item).map_err(|e| format!("recipe invalid: {e}"))?;
        if recipe.id.trim().is_empty() {
            return Err("recipe id must not be empty".to_string());
        }
        if recipe.command.trim().is_empty() {
            return Err(format!("recipe {} command must not be empty", recipe.id));
        }
        out.push(recipe);
    }
    Ok(out)
}

/// Discovers user recipes in `<config>/lsp/*.json` (W68-06). Invalid
/// files yield an `E_PARSE` status and never affect other recipes.
pub(crate) fn discover_user_recipes(
    fs: &dyn FileSystem,
    dir: &Path,
) -> (Recipes, Vec<RecipeFileStatus>) {
    let mut discovered = Recipes::empty();
    let mut statuses = Vec::new();
    match fs.metadata(dir) {
        Ok(meta) if meta.is_dir => {}
        Ok(_) => return (discovered, statuses),
        Err(error) if error.code == ErrorCode::NotFound => return (discovered, statuses),
        Err(error) => {
            statuses.push(RecipeFileStatus {
                path: dir.to_path_buf(),
                id: None,
                ok: false,
                error: Some(error),
            });
            return (discovered, statuses);
        }
    }
    let mut entries = match fs.read_dir_bounded(dir, 256) {
        Ok(listing) => listing.entries,
        Err(error) if error.code == ErrorCode::NotFound => return (discovered, statuses),
        Err(error) => {
            statuses.push(RecipeFileStatus {
                path: dir.to_path_buf(),
                id: None,
                ok: false,
                error: Some(error),
            });
            return (discovered, statuses);
        }
    };
    entries.sort_by(|a, b| a.file_name.cmp(&b.file_name));
    for entry in entries {
        if entry.is_dir {
            continue;
        }
        let path = entry.path.clone();
        if path.extension().and_then(|e| e.to_str()) != Some("json") {
            continue;
        }
        let stem = path.file_stem().map(|s| s.to_string_lossy().into_owned());
        let bytes = match fs.read(&path, 1024 * 1024) {
            Ok(bytes) => bytes,
            Err(error) => {
                statuses.push(RecipeFileStatus {
                    path,
                    id: stem,
                    ok: false,
                    error: Some(error),
                });
                continue;
            }
        };
        let text = String::from_utf8_lossy(bytes.as_slice());
        match parse_recipe_documents(&text) {
            Ok(recipes) => {
                let ids: Vec<String> = recipes.iter().map(|r| r.id.to_string()).collect();
                for recipe in recipes {
                    discovered.upsert(recipe);
                }
                statuses.push(RecipeFileStatus {
                    path,
                    id: Some(ids.join(",")),
                    ok: true,
                    error: None,
                });
            }
            Err(message) => {
                let error = ScodeError::new(
                    ErrorCode::Parse,
                    format!("recipe file {}: {message}", path.display()),
                )
                .with_detail(message)
                .with_source(path.display().to_string());
                statuses.push(RecipeFileStatus {
                    path,
                    id: stem,
                    ok: false,
                    error: Some(error),
                });
            }
        }
    }
    (discovered, statuses)
}

pub(crate) fn combined_base_recipes(state: &AppState) -> Recipes {
    let mut recipes = state.base_recipes.clone();
    for recipe in state.discovered_recipes.all() {
        recipes.upsert(recipe.clone());
    }
    recipes
}

fn deep_merge_json(target: &mut serde_json::Value, incoming: &serde_json::Value) {
    match (target, incoming) {
        (serde_json::Value::Object(a), serde_json::Value::Object(b)) => {
            for (k, v) in b {
                match a.get_mut(k) {
                    Some(existing) => deep_merge_json(existing, v),
                    None => {
                        a.insert(k.clone(), v.clone());
                    }
                }
            }
        }
        (t, v) => *t = v.clone(),
    }
}

fn insert_json_path(root: &mut serde_json::Value, path: &[&str], value: serde_json::Value) {
    let Some((last, rest)) = path.split_last() else {
        *root = value;
        return;
    };
    if !root.is_object() {
        *root = serde_json::Value::Object(serde_json::Map::new());
    }
    let mut current = root;
    for part in rest {
        if !current.is_object() {
            *current = serde_json::Value::Object(serde_json::Map::new());
        }
        let serde_json::Value::Object(map) = current else {
            return;
        };
        let entry = map
            .entry((*part).to_string())
            .or_insert_with(|| serde_json::Value::Object(serde_json::Map::new()));
        current = entry;
    }
    if !current.is_object() {
        *current = serde_json::Value::Object(serde_json::Map::new());
    }
    if let serde_json::Value::Object(map) = current {
        map.insert((*last).to_string(), value);
    }
}

fn build_lsp_root(effective: &EffectiveSettings) -> Option<serde_json::Value> {
    let mut root = serde_json::Value::Object(serde_json::Map::new());
    let mut any = false;
    for key in effective.origins().keys() {
        if key != "lsp" && !key.starts_with("lsp.") {
            continue;
        }
        let Some(text) = effective.value_json(key) else {
            continue;
        };
        let Ok(value) = serde_json::from_str::<serde_json::Value>(&text) else {
            continue;
        };
        if key == "lsp" && value.is_object() {
            deep_merge_json(&mut root, &value);
            any = true;
        } else if let Some(rest) = key.strip_prefix("lsp.") {
            let parts: Vec<&str> = rest.split('.').collect();
            if parts.iter().any(|p| p.is_empty()) {
                continue;
            }
            insert_json_path(&mut root, &parts, value);
            any = true;
        }
    }
    any.then_some(root)
}

#[derive(Default, Clone)]
struct LspOverride {
    command: Option<(String, SettingOrigin)>,
    args: Option<Vec<Box<str>>>,
    env: BTreeMap<Box<str>, Box<str>>,
    initialization_options: Option<String>,
    trace: Option<String>,
    disabled: Option<bool>,
}

fn parse_override(
    prefix: &str,
    value: &serde_json::Value,
    effective: &EffectiveSettings,
) -> Option<LspOverride> {
    let obj = value.as_object()?;
    let mut out = LspOverride::default();
    for (key, field) in obj {
        match key.as_str() {
            "command" => {
                if let Some(command) = field.as_str() {
                    out.command = Some((
                        command.to_string(),
                        effective.origin(&format!("{prefix}.command")),
                    ));
                }
            }
            "args" => {
                if let Some(items) = field.as_array() {
                    let mut args = Vec::new();
                    let mut ok = true;
                    for item in items {
                        if let Some(text) = item.as_str() {
                            args.push(Box::<str>::from(text));
                        } else {
                            ok = false;
                            break;
                        }
                    }
                    if ok {
                        out.args = Some(args);
                    }
                }
            }
            "env" => {
                if let Some(map) = field.as_object() {
                    for (env_key, env_value) in map {
                        if let Some(text) = env_value.as_str() {
                            out.env.insert(Box::from(env_key.as_str()), Box::from(text));
                        }
                    }
                }
            }
            "initializationOptions" | "initialization_options" => {
                out.initialization_options = Some(field.to_string());
            }
            "trace" => {
                if let Some(text) = field.as_str() {
                    out.trace = Some(text.to_string());
                }
            }
            "disabled" => {
                if let Some(flag) = field.as_bool() {
                    out.disabled = Some(flag);
                }
            }
            _ => {}
        }
    }
    Some(out)
}

fn compute_effective_recipes(
    base: &Recipes,
    effective: &EffectiveSettings,
    _trusted: bool,
) -> (Recipes, Vec<LspConsentInfo>) {
    let mut recipes = base.clone();
    let mut consents = Vec::new();
    let Some(root) = build_lsp_root(effective) else {
        return (recipes, consents);
    };
    let Some(root_obj) = root.as_object() else {
        return (recipes, consents);
    };
    let mut by_name: BTreeMap<String, LspOverride> = BTreeMap::new();
    let mut by_server: BTreeMap<String, LspOverride> = BTreeMap::new();
    let mut languages: BTreeMap<String, String> = BTreeMap::new();
    for (key, value) in root_obj {
        match key.as_str() {
            "enabled" => {}
            "languages" => {
                if let Some(map) = value.as_object() {
                    for (lang, target) in map {
                        if let Some(target) = target.as_str() {
                            languages.insert(lang.clone(), target.to_string());
                        }
                    }
                }
            }
            "servers" => {
                if let Some(map) = value.as_object() {
                    for (id, item) in map {
                        if let Some(parsed) =
                            parse_override(&format!("lsp.servers.{id}"), item, effective)
                        {
                            by_server.insert(id.clone(), parsed);
                        }
                    }
                }
            }
            other => {
                if let Some(parsed) = parse_override(&format!("lsp.{other}"), value, effective) {
                    by_name.insert(other.to_string(), parsed);
                }
            }
        }
    }
    for recipe in recipes.all_mut() {
        let mut command_origin = SettingOrigin::Default;
        let mut apply = |override_obj: &LspOverride| {
            if let Some((command, origin)) = &override_obj.command {
                recipe.command = Box::from(command.as_str());
                command_origin = *origin;
            }
            if let Some(args) = &override_obj.args {
                recipe.args = args.clone();
            }
            for (key, value) in &override_obj.env {
                recipe.env.insert(key.clone(), value.clone());
            }
            if let Some(init) = &override_obj.initialization_options {
                recipe.initialization_options = Some(init.clone());
            }
            if let Some(trace) = &override_obj.trace {
                recipe.trace = Some(Box::from(trace.as_str()));
            }
            if let Some(disabled) = override_obj.disabled {
                recipe.disabled = disabled;
            }
        };
        let langs: Vec<String> = recipe.languages.iter().map(|l| l.to_string()).collect();
        for lang in &langs {
            if let Some(override_obj) = by_name.get(lang) {
                apply(override_obj);
            }
        }
        if let Some(override_obj) = by_name.get(recipe.id.as_ref()) {
            apply(override_obj);
        }
        if let Some(override_obj) = by_server.get(recipe.id.as_ref()) {
            apply(override_obj);
        }
        if command_origin != SettingOrigin::Default {
            consents.push(LspConsentInfo {
                server_id: recipe.id.to_string(),
                command: recipe.command.to_string(),
                source: command_origin,
            });
        }
    }
    for (lang, server_id) in languages {
        recipes.set_language_mapping(&lang, &server_id);
    }
    (recipes, consents)
}

fn diff_effective(old: &EffectiveSettings, new: &EffectiveSettings) -> Vec<SettingDiff> {
    let mut keys: BTreeSet<String> = BTreeSet::new();
    keys.extend(old.origins().keys().cloned());
    keys.extend(new.origins().keys().cloned());
    keys.extend(old.unknown_keys());
    keys.extend(new.unknown_keys());
    let mut diffs = Vec::new();
    for key in keys {
        let before_value = old.value_json(&key);
        let after_value = new.value_json(&key);
        let before_origin = old.origin(&key);
        let after_origin = new.origin(&key);
        if before_value != after_value || before_origin != after_origin {
            diffs.push(SettingDiff {
                key,
                before_origin,
                after_origin,
                before_value,
                after_value,
            });
        }
    }
    diffs
}

fn recompute_all_project_recipes_locked(state: &mut AppState) {
    let base = combined_base_recipes(state);
    let mut handles: Vec<ProjectHandle> = state.projects.keys().copied().collect();
    handles.sort_by_key(|h| h.as_u64());
    for handle in handles {
        let Some(proj) = state.projects.get(&handle) else {
            continue;
        };
        let trusted = state.trust.is_trusted(&proj.root);
        let effective = proj.settings_effective.clone();
        let old_recipes = proj.recipes.clone();
        let old_consents = proj.lsp_consents.clone();
        let had_client = proj.client.is_some();
        let (recipes, consents) = compute_effective_recipes(&base, &effective, trusted);
        let new_consents: Vec<LspConsentInfo> = consents
            .iter()
            .filter(|c| !old_consents.contains(c))
            .cloned()
            .collect();
        for consent in new_consents {
            state.events.push_back(AppEvent::LspConsent {
                project: handle,
                server_id: consent.server_id,
                command: consent.command,
                source: consent.source,
            });
        }
        let recipes_changed = recipes != old_recipes;
        if let Some(proj) = state.projects.get_mut(&handle) {
            proj.recipes = recipes;
            proj.lsp_consents = consents;
            if recipes_changed && had_client && trusted {
                proj.needs_restart = true;
            }
        }
    }
}

pub(crate) fn rescan_user_recipes_locked(state: &mut AppState) -> bool {
    let fs = state.fs.clone();
    let dir = state.paths.lsp_dir();
    let (discovered, status) = discover_user_recipes(fs.as_ref(), &dir);
    let old_errors: BTreeMap<PathBuf, String> = state
        .recipe_status
        .iter()
        .filter_map(|s| {
            let error = s.error.as_ref()?;
            Some((s.path.clone(), error.message.clone()))
        })
        .collect();
    for status in &status {
        if let Some(error) = &status.error {
            let new_msg = error.message.clone();
            if old_errors.get(&status.path) != Some(&new_msg) {
                state.events.push_back(AppEvent::RecipeError {
                    path: status.path.clone(),
                    error: error.clone(),
                });
            }
        }
    }
    let changed = discovered != state.discovered_recipes;
    state.discovered_recipes = discovered;
    state.recipe_status = status;
    if changed {
        recompute_all_project_recipes_locked(state);
    }
    changed
}

pub(crate) fn reload_settings_locked(state: &mut AppState, rescan_recipes: bool) -> Vec<AppEvent> {
    if rescan_recipes {
        rescan_user_recipes_locked(state);
    }
    let fs = state.fs.clone();
    let paths = state.paths.clone();
    let env = process_env_pairs();
    let base = combined_base_recipes(state);
    let old_global_effective = state.settings_effective.clone();
    let old_global_settings = state.settings.clone();
    let active_project = state.active_project;
    let mut handles: Vec<ProjectHandle> = state.projects.keys().copied().collect();
    handles.sort_by_key(|h| h.as_u64());
    let mut chosen_layers: Option<SettingsLayers> = None;
    let mut chosen_effective: Option<EffectiveSettings> = None;
    for handle in handles {
        let Some(proj) = state.projects.get(&handle) else {
            continue;
        };
        let root = proj.root.clone();
        let trusted = state.trust.is_trusted(&root);
        let old_recipes = proj.recipes.clone();
        let old_consents = proj.lsp_consents.clone();
        let had_client = proj.client.is_some();
        let layers = layers_for_root(fs.as_ref(), &paths, Some(&root), env.clone());
        let effective = layers.merge_with_trust(trusted);
        let (recipes, consents) = compute_effective_recipes(&base, &effective, trusted);
        let new_consents: Vec<LspConsentInfo> = consents
            .iter()
            .filter(|c| !old_consents.contains(c))
            .cloned()
            .collect();
        for consent in new_consents {
            state.events.push_back(AppEvent::LspConsent {
                project: handle,
                server_id: consent.server_id,
                command: consent.command,
                source: consent.source,
            });
        }
        let recipes_changed = recipes != old_recipes;
        if let Some(proj) = state.projects.get_mut(&handle) {
            proj.settings_layers = layers.clone();
            proj.settings_effective = effective.clone();
            proj.recipes = recipes;
            proj.lsp_consents = consents;
            if recipes_changed && had_client && trusted {
                proj.needs_restart = true;
            }
        }
        if active_project == Some(handle) {
            chosen_layers = Some(layers);
            chosen_effective = Some(effective);
        }
    }
    let (global_layers, global_effective) = match (chosen_layers, chosen_effective) {
        (Some(layers), Some(effective)) => (layers, effective),
        _ => {
            let layers = layers_for_root(fs.as_ref(), &paths, None, env);
            let effective = layers.merge();
            (layers, effective)
        }
    };
    let new_settings = settings_from_effective(&global_effective);
    let diffs = diff_effective(&old_global_effective, &global_effective);
    state.settings_layers = global_layers;
    state.settings_effective = global_effective;
    let mut events = Vec::new();
    let settings_changed = *old_global_settings != new_settings || !diffs.is_empty();
    if *old_global_settings != new_settings {
        state.settings = Arc::new(new_settings.clone());
    }
    if settings_changed {
        events.push(AppEvent::SettingsChanged {
            settings: new_settings,
        });
    }
    if !diffs.is_empty() {
        events.push(AppEvent::SettingsDiff { diffs });
    }
    for event in &events {
        state.events.push_back(event.clone());
    }
    events
}

/// One non-recursive watch per settings folder (plus the root, to see
/// `.scode`/`.vscode` appear): never a second recursive watch of the
/// whole project. The thread sleeps on the watcher channel and takes
/// the app lock only when a settings file changed (or every two
/// seconds to notice the project closing); without a watcher it polls
/// the two files' mtimes twice a second, still lock-free until one
/// changes.
pub(crate) fn start_project_settings_watcher(app: &App, handle: ProjectHandle, root: PathBuf) {
    let state_weak: Weak<parking_lot::Mutex<AppState>> = Arc::downgrade(&app.state);
    let hub_weak: Weak<crate::types::CompletedHub> = Arc::downgrade(&app.hub);
    let compat = root.join(".vscode/settings.json");
    let workspace = root.join(".scode/settings.json");
    let _ = scode_proto::thread_names::spawn_named("scode-app-settings-ws", move || {
        let folders = [root.join(".scode"), root.join(".vscode")];
        let mut watcher = scode_workspace::Watcher::new_non_recursive(&root, &[]).ok();
        if let Some(w) = watcher.as_mut() {
            for folder in &folders {
                if folder.is_dir() {
                    let _ = w.add_path(folder);
                }
            }
        }
        let mut seen: Option<(Option<std::time::SystemTime>, Option<std::time::SystemTime>)> = None;
        loop {
            if state_weak.upgrade().is_none() {
                break;
            }
            let event = match &mut watcher {
                Some(w) => w.recv_timeout(Duration::from_secs(2)).ok().flatten(),
                None => {
                    std::thread::sleep(Duration::from_millis(500));
                    None
                }
            };
            let relevant = match &event {
                Some(WatchEvent::Batch(events)) => events.iter().any(|ev| {
                    ev.path == compat
                        || ev.path == workspace
                        || ev.old_path.as_deref() == Some(compat.as_path())
                        || ev.old_path.as_deref() == Some(workspace.as_path())
                }),
                Some(WatchEvent::RescanNeeded) => true,
                None => {
                    if watcher.is_some() {
                        false
                    } else {
                        let stamps = (mtime_of(&compat), mtime_of(&workspace));
                        let changed = seen.is_some_and(|seen| seen != stamps);
                        seen = Some(stamps);
                        changed
                    }
                }
            };
            if let Some(WatchEvent::Batch(events)) = &event
                && let Some(w) = watcher.as_mut()
            {
                for folder in &folders {
                    if events.iter().any(|ev| &ev.path == folder) && folder.is_dir() {
                        let _ = w.add_path(folder);
                    }
                }
            }
            if relevant {
                let Some(state_arc) = state_weak.upgrade() else {
                    break;
                };
                {
                    let mut state = state_arc.lock();
                    if !state.projects.contains_key(&handle) {
                        break;
                    }
                    reload_settings_locked(&mut state, false);
                }
                if let Some(hub) = hub_weak.upgrade() {
                    hub.notify_poll();
                }
            }
        }
    });
}

fn mtime_of(path: &Path) -> Option<std::time::SystemTime> {
    std::fs::metadata(path)
        .ok()
        .and_then(|meta| meta.modified().ok())
}

fn append_recipe_error_warnings(state: &AppState, report: &mut SettingsReport) {
    for status in &state.recipe_status {
        if let Some(error) = &status.error {
            let line = format!(
                "{}: {}: {}",
                error.code,
                status.path.display(),
                error.message
            );
            if !report.warnings.contains(&line) {
                report.warnings.push(line);
            }
        }
    }
}

/// The user settings file and the LSP config folder under the storage
/// root, watched non-recursively (the root plus `lsp/`); the thread
/// waits on the watcher channel and locks the app only to reload.
pub(crate) fn spawn_config_watcher(app: &App) {
    let state_weak: Weak<parking_lot::Mutex<AppState>> = Arc::downgrade(&app.state);
    let hub_weak: Weak<crate::types::CompletedHub> = Arc::downgrade(&app.hub);
    let (root, user_file, lsp_dir) = {
        let state = app.state.lock();
        (
            state.paths.root().to_path_buf(),
            settings_file_path(&state.paths),
            state.paths.lsp_dir(),
        )
    };
    let _ = scode_proto::thread_names::spawn_named("scode-app-settings-cfg", move || {
        let mut watcher = scode_workspace::Watcher::new_non_recursive(&root, &[]).ok();
        if let Some(w) = watcher.as_mut()
            && lsp_dir.is_dir()
        {
            let _ = w.add_path(&lsp_dir);
        }
        let mut seen: Option<Option<std::time::SystemTime>> = None;
        loop {
            if state_weak.upgrade().is_none() {
                break;
            }
            let event = match &mut watcher {
                Some(w) => w.recv_timeout(Duration::from_secs(2)).ok().flatten(),
                None => {
                    std::thread::sleep(Duration::from_millis(500));
                    None
                }
            };
            let relevant = match &event {
                Some(WatchEvent::Batch(events)) => events.iter().any(|ev| {
                    ev.path == user_file
                        || ev.old_path.as_deref() == Some(user_file.as_path())
                        || ev.path == lsp_dir
                        || ev.path.starts_with(&lsp_dir)
                        || ev
                            .old_path
                            .as_deref()
                            .is_some_and(|p| p.starts_with(&lsp_dir))
                }),
                Some(WatchEvent::RescanNeeded) => true,
                None => {
                    if watcher.is_some() {
                        false
                    } else {
                        let stamp = mtime_of(&user_file);
                        let changed = seen.is_some_and(|seen| seen != stamp);
                        seen = Some(stamp);
                        changed
                    }
                }
            };
            if let Some(WatchEvent::Batch(events)) = &event
                && let Some(w) = watcher.as_mut()
                && events.iter().any(|ev| ev.path == lsp_dir)
                && lsp_dir.is_dir()
            {
                let _ = w.add_path(&lsp_dir);
            }
            if relevant {
                let Some(state_arc) = state_weak.upgrade() else {
                    break;
                };
                {
                    let mut state = state_arc.lock();
                    reload_settings_locked(&mut state, true);
                }
                if let Some(hub) = hub_weak.upgrade() {
                    hub.notify_poll();
                }
            }
        }
    });
}

pub(crate) fn effective_query(q: &TextQuery, settings: &Settings) -> TextQuery {
    let mut effective = q.clone();
    for pattern in settings
        .files_exclude
        .iter()
        .chain(settings.search_exclude.iter())
    {
        if !effective.exclude.contains(pattern) {
            effective.exclude.push(pattern.clone());
        }
    }
    effective
}

fn validate_globs(list: &[String]) -> ScodeResult<()> {
    for pattern in list {
        if pattern.is_empty() {
            return Err(parse_detail("exclude glob must not be empty".to_string()));
        }
    }
    TextQuery {
        pattern: "x".to_string(),
        exclude: list.to_vec(),
        ..TextQuery::default()
    }
    .validate()
    .map_err(ensure_detail)?;
    Ok(())
}

impl App {
    /// Current effective settings snapshot (cheap `Arc` clone).
    #[must_use]
    pub fn settings(&self) -> Arc<Settings> {
        self.state.lock().settings.clone()
    }

    /// Effective settings snapshot with per-key origins (W68-02).
    #[must_use]
    pub fn effective_settings(&self) -> EffectiveSettings {
        self.state.lock().settings_effective.clone()
    }

    /// Effective settings for one open project (W68-02/05).
    pub fn settings_for(&self, project: ProjectHandle) -> ScodeResult<EffectiveSettings> {
        let state = self.state.lock();
        state
            .projects
            .get(&project)
            .map(|proj| proj.settings_effective.clone())
            .ok_or_else(|| not_found("project"))
    }

    /// Settings report for the active workspace: warnings plus
    /// ignored dangerous keys when untrusted (W68-01/03). Invalid
    /// user recipe files also surface as `E_PARSE` warnings here.
    #[must_use]
    pub fn settings_report(&self) -> SettingsReport {
        let state = self.state.lock();
        let mut report = state.settings_effective.report().clone();
        append_recipe_error_warnings(&state, &mut report);
        report
    }

    /// Settings report for one open project.
    pub fn settings_report_for(&self, project: ProjectHandle) -> ScodeResult<SettingsReport> {
        let state = self.state.lock();
        let mut report = state
            .projects
            .get(&project)
            .map(|proj| proj.settings_effective.report().clone())
            .ok_or_else(|| not_found("project"))?;
        append_recipe_error_warnings(&state, &mut report);
        Ok(report)
    }

    /// Raw settings layers of the active workspace (user, compat,
    /// workspace, env) as last loaded.
    #[must_use]
    pub fn settings_layers(&self) -> SettingsLayers {
        self.state.lock().settings_layers.clone()
    }

    /// User recipe file discovery status (W68-06). Invalid files
    /// carry `E_PARSE`.
    #[must_use]
    pub fn lsp_recipe_status(&self) -> Vec<RecipeFileStatus> {
        let mut state = self.state.lock();
        rescan_user_recipes_locked(&mut state);
        state.recipe_status.clone()
    }

    /// Consent-sheet rows for a project's workspace-configured
    /// server commands (W68-05).
    pub fn lsp_consents(&self, project: ProjectHandle) -> ScodeResult<Vec<LspConsentInfo>> {
        let state = self.state.lock();
        state
            .projects
            .get(&project)
            .map(|proj| proj.lsp_consents.clone())
            .ok_or_else(|| not_found("project"))
    }

    /// Applies a settings patch live. Validation is atomic:
    /// an invalid patch returns `E_PARSE` with detail and
    /// applies nothing. The accepted keys are written to the user
    /// settings layer, layers are re-merged, and `SettingsChanged` /
    /// `SettingsDiff` are broadcast. `lsp.enabled=false` shuts
    /// running clients down; `true` attaches live-trusted projects.
    pub fn update_settings(&self, patch: SettingsPatch) -> ScodeResult<()> {
        if let Some(label) = &patch.files_encoding
            && encoding_from_label(label).is_none()
        {
            return Err(parse_detail(format!(
                "files.encoding {label:?} is not a known encoding label (auto|utf8|utf8bom|utf16le|utf16be|latin1)"
            )));
        }
        if let Some(value) = patch.tab_size
            && (value == 0 || value > u32::from(u8::MAX))
        {
            return Err(parse_detail(
                "editor.tab_size must be between 1 and 255".to_string(),
            ));
        }
        if let Some(value) = &patch.default_eol
            && !matches!(
                value.to_ascii_lowercase().as_str(),
                "lf" | "crlf" | "cr" | "mixed"
            )
        {
            return Err(parse_detail(format!(
                "editor.default_eol {value:?} is not one of lf|crlf|cr|mixed"
            )));
        }
        if let Some(list) = &patch.files_exclude {
            validate_globs(list)?;
        }
        if let Some(list) = &patch.search_exclude {
            validate_globs(list)?;
        }
        let old_lsp_enabled = self.state.lock().settings.lsp_enabled;
        {
            let mut state = self.state.lock();
            let user_path = settings_file_path(&state.paths);
            let mut user_text = state
                .settings_layers
                .user_text()
                .map(|s| s.to_string())
                .or_else(|| read_text_layer(state.fs.as_ref(), &user_path));
            let mut apply = |key: &str, json: String| -> ScodeResult<()> {
                let next = layer_file_set(user_text.as_deref(), key, Some(&json))
                    .map_err(ensure_detail)?;
                user_text = Some(next);
                Ok(())
            };
            if let Some(value) = patch.tab_size {
                apply("editor.tab_size", value.to_string())?;
            }
            if let Some(value) = patch.insert_spaces {
                apply("editor.insert_spaces", value.to_string())?;
            }
            if let Some(value) = &patch.default_eol {
                apply(
                    "editor.default_eol",
                    serde_json::to_string(value).unwrap_or_default(),
                )?;
            }
            if let Some(value) = &patch.files_encoding {
                apply(
                    "files.encoding",
                    serde_json::to_string(value).unwrap_or_default(),
                )?;
            }
            if let Some(value) = &patch.files_exclude {
                apply(
                    "files.exclude",
                    serde_json::to_string(value).unwrap_or_default(),
                )?;
            }
            if let Some(value) = &patch.search_exclude {
                apply(
                    "search.exclude",
                    serde_json::to_string(value).unwrap_or_default(),
                )?;
            }
            if let Some(value) = patch.lsp_enabled {
                apply("lsp.enabled", value.to_string())?;
            }
            drop(apply);
            let candidate_sources = SettingsSources {
                user: user_text.clone(),
                vscode: state.settings_layers.compat_text().map(|s| s.to_string()),
                scode: state
                    .settings_layers
                    .workspace_text()
                    .map(|s| s.to_string()),
                env: state.settings_layers.env().to_vec(),
            };
            let trusted = state
                .active_project
                .is_none_or(|h| state.project_live_trusted(h));
            let candidate =
                SettingsLayers::from_sources(&candidate_sources).merge_with_trust(trusted);
            let _ = settings_from_effective(&candidate);
            if let Some(text) = &user_text {
                state.fs.write_atomic(
                    &user_path,
                    text.as_bytes(),
                    scode_workspace::WriteOptions::default(),
                )?;
            }
            reload_settings_locked(&mut state, false);
        }
        self.hub.notify_poll();
        let new_lsp_enabled = self.state.lock().settings.lsp_enabled;
        if old_lsp_enabled && !new_lsp_enabled {
            let (clients, docs) = {
                let mut state = self.state.lock();
                let mut clients = Vec::new();
                let mut affected = Vec::new();
                for proj in state.projects.values_mut() {
                    if let Some(client) = proj.client.take() {
                        clients.push(client);
                        affected.push(proj.handle);
                    }
                }
                let docs = state
                    .docs
                    .values()
                    .filter(|d| affected.contains(&d.project))
                    .map(|d| d.handle)
                    .collect::<Vec<_>>();
                (clients, docs)
            };
            if !docs.is_empty() {
                self.hub.cancel_for_docs(&docs);
            }
            for client in &clients {
                self.shutdown_client_blocking(client);
            }
        } else if !old_lsp_enabled && new_lsp_enabled {
            self.attach_clients_to_live_trusted();
        }
        Ok(())
    }

    /// Resets one setting by deleting the override from the layer
    /// that currently supplies it (W68-07). Resetting a workspace
    /// override reveals the next lower layer (for example User) and
    /// emits `SettingsDiff`. Compat (`.vscode`) is read-only and
    /// env cannot be edited, so those return an error.
    pub fn reset_setting(&self, key: &str) -> ScodeResult<()> {
        let mut state = self.state.lock();
        let origin = state.settings_effective.origin(key);
        let path = match origin {
            SettingOrigin::Default => return Ok(()),
            SettingOrigin::User => settings_file_path(&state.paths),
            SettingOrigin::Workspace => {
                let handle = state
                    .active_project
                    .ok_or_else(|| not_found("active workspace"))?;
                let root = state
                    .projects
                    .get(&handle)
                    .map(|p| p.root.clone())
                    .ok_or_else(|| not_found("active workspace"))?;
                root.join(".scode/settings.json")
            }
            SettingOrigin::Compat => {
                return Err(ScodeError::new(
                    ErrorCode::Permission,
                    "\".vscode/settings.json\" is read-only compatibility settings; override in user settings instead",
                ));
            }
            SettingOrigin::Env => {
                return Err(ScodeError::new(
                    ErrorCode::Unsupported,
                    "environment overrides (SCODE__*) cannot be reset from settings",
                ));
            }
        };
        let existing = read_text_layer(state.fs.as_ref(), &path);
        let next = layer_file_set(existing.as_deref(), key, None).map_err(ensure_detail)?;
        state.fs.write_atomic(
            &path,
            next.as_bytes(),
            scode_workspace::WriteOptions::default(),
        )?;
        reload_settings_locked(&mut state, false);
        drop(state);
        self.hub.notify_poll();
        Ok(())
    }

    /// Restarts the LSP client for a trusted project:
    /// pending requests stale-drop, the old client shuts
    /// down (bounded), and a fresh client opens the same
    /// documents on the same recipes. Untrusted projects
    /// refuse `E_PERMISSION` and mutate nothing.
    pub fn restart_lsp(&self, project: ProjectHandle) -> ScodeResult<()> {
        let (root, recipes, docs, doc_handles, old_client) = {
            let mut state = self.state.lock();
            let (root, recipes) = {
                let proj = state
                    .projects
                    .get(&project)
                    .ok_or_else(|| not_found("project"))?;
                if proj.detached || !state.trust.is_trusted(&proj.root) {
                    return Err(ScodeError::new(
                        ErrorCode::Permission,
                        "LSP restart requires a trusted project",
                    ));
                }
                if !state.settings.lsp_enabled {
                    return Err(ScodeError::new(
                        ErrorCode::Unsupported,
                        "LSP disabled by settings (lsp.enabled=false)",
                    ));
                }
                (proj.root.clone(), proj.recipes.clone())
            };
            for entry in state.docs.values_mut().filter(|d| d.project == project) {
                entry.last_diagnostics_generation = 0;
            }
            let old_client = state.projects.get_mut(&project).and_then(|proj| {
                proj.needs_restart = false;
                proj.client.take()
            });
            let mut docs = Vec::new();
            let mut doc_handles = Vec::new();
            for entry in state.docs.values().filter(|d| d.project == project) {
                doc_handles.push(entry.handle);
                if let Some(lang) = &entry.language_name
                    && !entry.is_detached()
                {
                    docs.push((
                        entry.doc_id,
                        entry.path.clone(),
                        lang.clone(),
                        entry.doc.text(),
                    ));
                }
            }
            (root, recipes, docs, doc_handles, old_client)
        };
        if !doc_handles.is_empty() {
            self.hub.cancel_for_docs(&doc_handles);
        }
        if let Some(old_client) = &old_client {
            self.shutdown_client_blocking(old_client);
        }
        let fresh = self.make_client(&root, &recipes)?;
        let attached = {
            let mut state = self.state.lock();
            let live = state.project_live_trusted(project);
            match state.projects.get_mut(&project) {
                Some(proj) if live && proj.client.is_none() => {
                    proj.client = Some(fresh.clone());
                    proj.trusted = true;
                    true
                }
                Some(proj) => {
                    proj.trusted = live;
                    false
                }
                None => false,
            }
        };
        if !attached {
            self.shutdown_client_blocking(&fresh);
            let exists = self.state.lock().projects.contains_key(&project);
            return Err(if exists {
                ScodeError::new(ErrorCode::Permission, "trust revoked during LSP restart")
            } else {
                not_found("project")
            });
        }
        for (doc_id, path, lang, text) in &docs {
            let uri = scode_lsp::features::path_to_file_uri(path);
            let _ = fresh.open_document(*doc_id, &uri, lang, text);
        }
        self.hub.notify_poll();
        Ok(())
    }

    /// Recipe rows for a project's languages: which servers
    /// exist and whether their binary resolves. Never spawns;
    /// untrusted projects still list.
    pub fn lsp_recipes(&self, project: ProjectHandle) -> ScodeResult<Vec<RecipeInfo>> {
        let recipes = {
            let mut state = self.state.lock();
            rescan_user_recipes_locked(&mut state);
            let proj = state
                .projects
                .get(&project)
                .ok_or_else(|| not_found("project"))?;
            proj.recipes.clone()
        };
        let mut out = Vec::new();
        for recipe in recipes.all() {
            let available = matches!(
                recipes.status_of(&recipe.id, &[]),
                Some(scode_lsp::router::RecipeStatus::Installed(_))
            );
            let install_command = recipe
                .install
                .get(std::env::consts::OS)
                .or_else(|| recipe.install.get("linux"))
                .or_else(|| recipe.install.values().next())
                .map(|hint| hint.to_string());
            for language in &recipe.languages {
                out.push(RecipeInfo {
                    language: language.to_string(),
                    display_name: recipe.name.to_string(),
                    available,
                    install_command: install_command.clone(),
                });
            }
        }
        Ok(out)
    }

    /// Effective recipe set for one project (base recipes plus
    /// user recipe files plus workspace overrides, trust-gated).
    pub fn lsp_effective_recipes(&self, project: ProjectHandle) -> ScodeResult<Recipes> {
        let mut state = self.state.lock();
        rescan_user_recipes_locked(&mut state);
        let state = &*state;
        state
            .projects
            .get(&project)
            .map(|proj| proj.recipes.clone())
            .ok_or_else(|| not_found("project"))
    }

    /// Overrides the language of one document (syntax +
    /// LSP routing), persisted in `TabState.language_override`
    /// and re-applied on session restore. `plaintext` clears
    /// syntax and LSP routing. Unknown ids refuse `E_PARSE`.
    pub fn set_language(
        &self,
        project: ProjectHandle,
        doc: DocHandle,
        lang: &str,
    ) -> ScodeResult<()> {
        let mut state = self.state.lock();
        {
            let entry = state.docs.get(&doc).ok_or_else(|| not_found("document"))?;
            if entry.project != project {
                return Err(not_found("document in project"));
            }
        }
        if !known_language(&state, project, lang) {
            return Err(parse_detail(format!(
                "unknown language id {lang:?} (no syntax pack or LSP recipe)"
            )));
        }
        if let Some(entry) = state.docs.get_mut(&doc) {
            entry.tab_state.language_override = Some(lang.to_string());
        }
        apply_language_override_locked(&mut state, doc, Some(lang))?;
        persist_session_locked(&mut state, project);
        Ok(())
    }

    /// Prepares a rename at a UTF-16 offset (async): the
    /// server's `prepareRename` when it advertises
    /// `prepareProvider`, else the word at the cursor
    /// computed locally under the same validation.
    pub fn prepare_rename(
        &self,
        project: ProjectHandle,
        doc: DocHandle,
        utf16_offset: u32,
    ) -> ScodeResult<PendingRequest<PrepareRename>> {
        let (client, doc_id, lang, rev, recipes) = self.lsp_for(doc)?;
        let (pos, text) = {
            let state = self.state.lock();
            let entry = state.docs.get(&doc).ok_or_else(|| not_found("document"))?;
            if entry.project != project {
                return Err(not_found("document in project"));
            }
            (entry.doc.utf16_to_line_col(utf16_offset)?, entry.doc.text())
        };
        let timeout = self.state.lock().request_timeout;
        let reg = register::<PrepareRename>(self, doc, rev);
        let pending = reg.pending;
        let (tx, flag) = (reg.tx.clone(), reg.flag.clone());
        let req_id = pending.id();
        let hub = self.hub.clone();
        let state_arc = self.state.clone();
        self.runtime().spawn(async move {
            let mut result: ScodeResult<PrepareRename> = async {
                wait_ready(&client, &recipes, &lang, timeout, &flag).await?;
                let server = client.prepare_rename(doc_id, pos).await?;
                match server {
                    Some(out) => prepare_from_server(&text, &out.range, out.placeholder.as_deref()),
                    None => fallback_prepare(&text, utf16_offset),
                }
            }
            .await;
            let cancelled_stamp = if result.is_ok() {
                let rev_fresh =
                    state_arc.lock().docs.get(&doc).map(|e| e.doc.revision()) == Some(rev);
                let cancelled_now = hub.is_cancelled(req_id);
                if cancelled_now || !rev_fresh {
                    result = Err(ScodeError::cancelled());
                }
                cancelled_now
            } else {
                hub.is_cancelled(req_id)
            };
            let completed = match &result {
                Ok(v) => CompletedResult::PrepareRename(v.clone()),
                Err(e) => CompletedResult::Error(e.clone()),
            };
            let _ = tx.send(result);
            hub.push(RawCompleted {
                request: req_id,
                doc,
                rev,
                effective_rev: rev,
                cancelled: cancelled_stamp,
                applied: false,
                result: completed,
            });
        });
        Ok(pending)
    }

    /// Symbol rename with preview support (async). With
    /// `dry_run` nothing is applied: the outcome and the
    /// `Completed::RenamePreview` event carry the count of
    /// editable occurrences in the server plan.
    pub fn rename_symbol_with_opts(
        &self,
        doc: DocHandle,
        pos: LineCol,
        new_name: &str,
        opts: RenameOpts,
    ) -> ScodeResult<PendingRequest<RenameOutcome>> {
        let (client, doc_id, lang, rev, recipes) = self.lsp_for(doc)?;
        let timeout = self.state.lock().request_timeout;
        let reg = register::<RenameOutcome>(self, doc, rev);
        let pending = reg.pending;
        let (tx, flag) = (reg.tx.clone(), reg.flag.clone());
        let req_id = pending.id();
        let hub = self.hub.clone();
        let state_arc = self.state.clone();
        let new_name = new_name.to_string();
        self.runtime().spawn(async move {
            let mut applied = false;
            let mut in_apply = false;
            let mut result: ScodeResult<RenameOutcome> = async {
                wait_ready(&client, &recipes, &lang, timeout, &flag).await?;
                let fut = client.rename(doc_id, pos, &new_name);
                let plan = tokio::select! {
                    biased;
                    _ = cancel_wait(flag.clone()) => return Err(ScodeError::cancelled()),
                    v = fut => v?,
                };
                if flag.is_set() {
                    return Err(ScodeError::cancelled());
                }
                let mut state = state_arc.lock();
                let project = {
                    let entry = state.docs.get(&doc).ok_or_else(|| not_found("document"))?;
                    if entry.doc.revision() != rev {
                        return Err(ScodeError::cancelled());
                    }
                    entry.project
                };
                if opts.dry_run {
                    let count = plan
                        .ops()
                        .iter()
                        .map(|op| match op {
                            PlannedOp::Edit { edits_desc, .. } => edits_desc.len(),
                            _ => 0,
                        })
                        .sum();
                    return Ok(RenameOutcome::Preview { count });
                }
                in_apply = true;
                let applied_result =
                    apply_plan_locked(&mut state, project, &plan, EditOrigin::Rename);
                match applied_result {
                    Ok(report) => {
                        applied = true;
                        Ok(RenameOutcome::Applied { report })
                    }
                    Err(e) => Err(e),
                }
            }
            .await;
            let surface_error =
                in_apply && matches!(&result, Err(e) if e.code != ErrorCode::Cancelled);
            let effective_rev = if result.is_ok() || surface_error {
                state_arc
                    .lock()
                    .docs
                    .get(&doc)
                    .map(|e| e.doc.revision())
                    .unwrap_or(rev)
            } else {
                rev
            };
            let cancelled_stamp = if result.is_ok() && applied {
                hub.forget(req_id);
                false
            } else if result.is_ok() {
                let cur = state_arc.lock().docs.get(&doc).map(|e| e.doc.revision());
                let cancelled_now = hub.is_cancelled(req_id);
                if cancelled_now || cur != Some(effective_rev) {
                    result = Err(ScodeError::cancelled());
                }
                cancelled_now
            } else {
                hub.is_cancelled(req_id)
            };
            let applied_stamp = applied && result.is_ok();
            let completed = match &result {
                Ok(RenameOutcome::Applied { report }) => CompletedResult::Rename(report.clone()),
                Ok(RenameOutcome::Preview { count }) => {
                    CompletedResult::RenamePreview { count: *count }
                }
                Err(e) => CompletedResult::Error(e.clone()),
            };
            let _ = tx.send(result);
            hub.push(RawCompleted {
                request: req_id,
                doc,
                rev,
                effective_rev,
                cancelled: cancelled_stamp,
                applied: applied_stamp,
                result: completed,
            });
        });
        Ok(pending)
    }

    /// Starts a streamed workspace search: rows arrive as
    /// `AppEvent::SearchRows` through `poll_events` in
    /// exactly the batch emission order. At most 64 row
    /// chunks queue ahead of the poller (the pool's own
    /// inflight-file cap applies beneath that).
    pub fn search_workspace_streamed(
        &self,
        project: ProjectHandle,
        q: &TextQuery,
    ) -> ScodeResult<SearchHandle> {
        let (index, root, dirty, effective) = {
            let mut state = self.state.lock();
            crate::shared::drain_all_shared_locked(&mut state);
            let proj = state
                .projects
                .get(&project)
                .ok_or_else(|| not_found("project"))?;
            let mut dirty: Vec<(PathBuf, String)> = state
                .docs
                .values()
                .filter(|d| d.project == project && d.doc.is_dirty() && !d.is_detached())
                .map(|d| (d.path.clone(), d.doc.text()))
                .collect();
            dirty.sort_by(|a, b| a.0.cmp(&b.0));
            (
                proj.index.clone(),
                proj.root.clone(),
                dirty,
                effective_query(q, &state.settings),
            )
        };
        effective.validate().map_err(ensure_detail)?;
        let token = scode_search::CancelToken::new();
        let (tx, rx) = mpsc::sync_channel::<SearchStreamMsg>(64);
        let handle = {
            let mut state = self.state.lock();
            if !state.projects.contains_key(&project) {
                return Err(not_found("project"));
            }
            let handle = SearchHandle::new(state.next_search);
            state.next_search = state.next_search.saturating_add(1);
            state.searches.insert(
                handle,
                SearchStream {
                    project,
                    token: token.clone(),
                    rx,
                },
            );
            handle
        };
        let hub = self.hub.clone();
        let spawned = scode_proto::thread_names::spawn_named("scode-search-stream", move || {
            let mut sink = StreamSink {
                tx: tx.clone(),
                hub: hub.clone(),
                dirty_paths: dirty.iter().map(|(path, _)| path.clone()).collect(),
                delivered: 0,
                stopped: false,
            };
            let _ = run_stream(
                index.as_deref(),
                &root,
                &effective,
                &dirty,
                &token,
                &mut sink,
            );
            let _ = tx.send(SearchStreamMsg::Done);
            hub.notify_poll();
        });
        if let Err(e) = spawned {
            self.state.lock().searches.remove(&handle);
            return Err(ScodeError::new(
                ErrorCode::Internal,
                format!("search thread spawn: {e}"),
            ));
        }
        Ok(handle)
    }

    /// Cancels a streamed search (idempotent while live).
    /// The handle stays registered until its `done` rows
    /// drain, then is forgotten. Returns false for unknown
    /// or finished handles.
    #[must_use]
    pub fn cancel_search(&self, handle: SearchHandle) -> bool {
        let token = {
            let state = self.state.lock();
            state
                .searches
                .get(&handle)
                .map(|stream| stream.token.clone())
        };
        match token {
            Some(token) => {
                token.cancel();
                true
            }
            None => false,
        }
    }

    /// Clears persistent index state (frecency/query history) for a
    /// project; the in-memory file list keeps working.
    pub fn clear_index(&self, project: ProjectHandle) -> ScodeResult<()> {
        let state = self.state.lock();
        let proj = state
            .projects
            .get(&project)
            .ok_or_else(|| crate::features::not_found("project"))?;
        if let Some(index) = &proj.index {
            index.reset_persistent()?;
        }
        Ok(())
    }

    /// Converts a `file://` URI from an LSP result into a path.
    pub fn uri_to_path(&self, uri: &str) -> ScodeResult<PathBuf> {
        scode_lsp::features::uri_to_path(uri)
    }

    /// Opens a document outside every project root (or
    /// read-only inside one): saves refuse `E_PERMISSION`,
    /// no LSP client attaches, and the file is watched
    /// individually when it lives in a synthetic detached
    /// project. Buffer edits are allowed but unsaveable.
    pub fn open_document_read_only(&self, path: &Path) -> ScodeResult<DocHandle> {
        let resolved = canon(path);
        let meta = {
            let state = self.state.lock();
            state.fs.metadata(&resolved)?
        };
        if !meta.is_file {
            return Err(ScodeError::new(
                ErrorCode::NotFound,
                format!("{} is not a file", resolved.display()),
            ));
        }
        let parent = resolved
            .parent()
            .map(|p| p.to_path_buf())
            .ok_or_else(|| not_found("parent directory"))?;
        let (handle, fresh_detached) = {
            let mut state = self.state.lock();
            if let Some(existing) = state.docs.values().find(|d| d.path == resolved) {
                return Ok(existing.handle);
            }
            state.readonly_paths.insert(resolved.clone());
            if let Some(proj) = state
                .projects
                .values()
                .find(|p| !p.detached && resolved.starts_with(&p.root))
            {
                (proj.handle, None)
            } else if let Some(proj) = state
                .projects
                .values()
                .find(|p| p.detached && p.detached_file.as_deref() == Some(resolved.as_path()))
            {
                (proj.handle, None)
            } else {
                let handle = ProjectHandle::new(state.next_project);
                state.next_project = state.next_project.saturating_add(1);
                let base_recipes = combined_base_recipes(&state);
                state.projects.insert(
                    handle,
                    crate::state::ProjectState {
                        handle,
                        root: parent.clone(),
                        trusted: false,
                        index: None,
                        engine: scode_index::EngineId::Ignore,
                        watcher: None,
                        index_watch: None,
                        client: None,
                        recipes: base_recipes,
                        settings_layers: SettingsLayers::new(),
                        settings_effective: SettingsLayers::new().merge(),
                        lsp_consents: Vec::new(),
                        needs_restart: false,
                        index_partial_emitted: false,
                        index_complete_emitted: false,
                        index_is_placeholder: false,
                        #[cfg(test)]
                        installer_done: false,
                        last_status: None,
                        pending_fs_events: std::collections::VecDeque::new(),
                        fs_batch: None,
                        session_last_write: None,
                        session_dirty: false,
                        window_layout: None,
                        detached: true,
                        detached_file: Some(resolved.clone()),
                        move_scan_revision: None,
                        move_scan_at: None,
                        move_scans: 0,
                    },
                );
                (handle, Some(resolved.clone()))
            }
        };
        let doc = {
            let mut state = self.state.lock();
            match crate::project::open_document_locked(&mut state, handle, &resolved, true) {
                Ok(doc) => doc,
                Err(e) => {
                    crate::state::refresh_readonly_path(&mut state, &resolved);
                    return Err(e);
                }
            }
        };
        if let Some(file) = fresh_detached {
            let state_arc = self.state.clone();
            let hub = self.hub.clone();
            let _ = scode_proto::thread_names::spawn_named("scode-app-ro-watch", move || {
                if let Ok(watcher) = scode_workspace::Watcher::new_single_file(&file, &[]) {
                    let mut state = state_arc.lock();
                    let mut installed = false;
                    if let Some(proj) = state.projects.get_mut(&handle)
                        && proj.detached
                        && proj.detached_file.as_deref() == Some(file.as_path())
                        && proj.watcher.is_none()
                    {
                        proj.watcher = Some(watcher);
                        installed = true;
                    }
                    if installed {
                        let mirror_hash = state
                            .docs
                            .values()
                            .find(|d| d.project == handle && d.path == file)
                            .map(|d| d.file_state.disk_hash);
                        if let Some(mirror_hash) = mirror_hash {
                            let event_kind =
                                match state.fs.read(&file, crate::project::MAX_DOC_BYTES) {
                                    Ok(bytes) => {
                                        if hash_bytes(bytes.as_slice()) == mirror_hash {
                                            None
                                        } else {
                                            Some(FsEventKind::Modified)
                                        }
                                    }
                                    Err(e) if e.code == ErrorCode::NotFound => {
                                        Some(FsEventKind::Removed)
                                    }
                                    Err(_) => None,
                                };
                            if let Some(kind) = event_kind
                                && let Some(proj) = state.projects.get_mut(&handle)
                            {
                                proj.pending_fs_events.push_back(FsEvent {
                                    kind,
                                    path: file.clone(),
                                    old_path: None,
                                    cookie: None,
                                });
                            }
                        }
                    }
                    drop(state);
                    hub.notify_poll();
                }
            });
        }
        Ok(doc)
    }
}

pub(crate) fn known_language(state: &AppState, project: ProjectHandle, lang: &str) -> bool {
    !lang.is_empty()
        && (lang == "plaintext"
            || state.registry.by_name(lang).is_some()
            || state.projects.get(&project).is_some_and(|proj| {
                proj.recipes
                    .all()
                    .iter()
                    .any(|recipe| recipe.languages.iter().any(|l| l.as_ref() == lang))
            }))
}

pub(crate) fn apply_language_override_locked(
    state: &mut AppState,
    doc: DocHandle,
    lang: Option<&str>,
) -> ScodeResult<()> {
    let (doc_id, path, project, text) = {
        let entry = state.docs.get(&doc).ok_or_else(|| not_found("document"))?;
        (
            entry.doc_id,
            entry.path.clone(),
            entry.project,
            entry.doc.text(),
        )
    };
    if let Some(name) = lang
        && !known_language(state, project, name)
    {
        return Err(parse_detail(format!(
            "unknown language id {name:?} (no syntax pack or LSP recipe)"
        )));
    }
    let registry = state.registry.clone();
    let (language_name, syntax_id) = match lang {
        None | Some("plaintext") => (None, None),
        Some(name) => {
            let id = registry.by_name(name);
            (Some(name.to_string()), id)
        }
    };
    let syntax = match syntax_id {
        Some(id) => scode_syntax::Document::open(&registry, id, &text).ok(),
        None => None,
    };
    let client = state.live_client(project);
    if let Some(client) = &client {
        let _ = client.close_document(doc_id);
        if let Some(language) = &language_name {
            let uri = scode_lsp::features::path_to_file_uri(&path);
            let _ = client.open_document(doc_id, &uri, language, &text);
        }
    }
    let entry = state
        .docs
        .get_mut(&doc)
        .ok_or_else(|| not_found("document"))?;
    entry.language_name = language_name;
    entry.syntax_language_id = syntax_id;
    entry.syntax = syntax;
    entry.syntax_stale = false;
    entry.folds_cache = None;
    Ok(())
}

fn slice_utf16(text: &str, start: u32, end: u32) -> String {
    let units: Vec<u16> = text
        .encode_utf16()
        .skip(start as usize)
        .take(end.saturating_sub(start) as usize)
        .collect();
    String::from_utf16_lossy(&units)
}

fn prepare_from_server(
    text: &str,
    range: &scode_proto::LineColRange,
    placeholder: Option<&str>,
) -> ScodeResult<PrepareRename> {
    let coords = scode_doc::DocCoords::new(text);
    let start = coords.line_col_to_utf16(range.start)?;
    let end = coords.line_col_to_utf16(range.end)?;
    let placeholder = match placeholder {
        Some(p) => p.to_string(),
        None => slice_utf16(text, start, end),
    };
    Ok(PrepareRename {
        range: Utf16Range { start, end },
        placeholder,
    })
}

fn is_word_char(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

fn fallback_prepare(text: &str, offset: u32) -> ScodeResult<PrepareRename> {
    let coords = scode_doc::DocCoords::new(text);
    let pos = coords.utf16_to_line_col(offset)?;
    let line = text.lines().nth(pos.line as usize).unwrap_or("");
    let chars: Vec<char> = line.chars().collect();
    let mut col16 = 0u32;
    let mut target: Option<usize> = None;
    for (index, c) in chars.iter().enumerate() {
        let width = u32::try_from(c.len_utf16()).unwrap_or(u32::MAX);
        if pos.column_utf16 < col16 + width {
            target = Some(index);
            break;
        }
        col16 += width;
    }
    let start_index = match target {
        Some(index) if is_word_char(chars[index]) => index,
        Some(_) => {
            return Err(ScodeError::new(
                ErrorCode::Unsupported,
                format!("no renameable word at utf16 offset {offset}"),
            ));
        }
        None => {
            let last = chars.len().checked_sub(1).ok_or_else(|| {
                ScodeError::new(
                    ErrorCode::Unsupported,
                    format!("no renameable word at utf16 offset {offset}"),
                )
            })?;
            if !is_word_char(chars[last]) {
                return Err(ScodeError::new(
                    ErrorCode::Unsupported,
                    format!("no renameable word at utf16 offset {offset}"),
                ));
            }
            last
        }
    };
    let mut start = start_index;
    while start > 0 && is_word_char(chars[start - 1]) {
        start -= 1;
    }
    let mut end = start_index + 1;
    while end < chars.len() && is_word_char(chars[end]) {
        end += 1;
    }
    let col_at = |index: usize| -> u32 {
        chars[..index]
            .iter()
            .map(|c| u32::try_from(c.len_utf16()).unwrap_or(0))
            .sum()
    };
    let range_start = LineCol::new(pos.line, col_at(start));
    let range_end = LineCol::new(pos.line, col_at(end));
    Ok(PrepareRename {
        range: Utf16Range {
            start: coords.line_col_to_utf16(range_start)?,
            end: coords.line_col_to_utf16(range_end)?,
        },
        placeholder: chars[start..end].iter().collect(),
    })
}

struct StreamSink {
    tx: mpsc::SyncSender<SearchStreamMsg>,
    hub: Arc<crate::types::CompletedHub>,
    dirty_paths: Vec<PathBuf>,
    delivered: usize,
    stopped: bool,
}

impl StreamSink {
    fn send_rows(&mut self, rows: Vec<FileMatch>) {
        if self.stopped || rows.is_empty() {
            return;
        }
        if self.tx.send(SearchStreamMsg::Rows(rows)).is_err() {
            self.stopped = true;
            return;
        }
        self.hub.notify_poll();
    }
}

impl MatchSink for StreamSink {
    fn on_file(&mut self, _path: &Path) -> bool {
        !self.stopped
    }

    fn on_match(&mut self, m: &FileMatch) -> bool {
        if !self.dirty_paths.contains(&m.path) {
            self.delivered += 1;
        }
        !self.stopped
    }

    fn on_file_done(&mut self, path: &Path, matches: &[FileMatch]) {
        if self.dirty_paths.iter().any(|p| p == path) {
            return;
        }
        self.send_rows(matches.to_vec());
    }
}

fn run_stream(
    index: Option<&dyn scode_index::FileIndex>,
    root: &Path,
    q: &TextQuery,
    dirty: &[(PathBuf, String)],
    token: &scode_search::CancelToken,
    sink: &mut StreamSink,
) -> ScodeResult<()> {
    scode_search::search_text(index, root, q, sink, token, 0)?;
    if q.max_results == 0 || sink.stopped {
        return Ok(());
    }
    let compiled = q.validate()?;
    for (path, text) in dirty {
        if sink.delivered >= q.max_results {
            break;
        }
        let remaining = q.max_results - sink.delivered;
        let mut slice_sink = scode_search::CollectSink::new();
        scode_search::search_slice_compiled(
            path,
            text.as_bytes(),
            &compiled,
            remaining,
            &mut slice_sink,
            token,
        )?;
        sink.delivered += slice_sink.matches.len();
        sink.send_rows(slice_sink.matches);
        if sink.stopped {
            break;
        }
    }
    Ok(())
}
