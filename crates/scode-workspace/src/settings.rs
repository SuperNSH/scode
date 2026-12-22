//! Layered JSONC settings (090 §9; precedence in 030 §8):
//! built-in defaults < user < `.vscode` (read-only compat) <
//! `.scode` workspace < environment (`SCODE__SECTION__KEY`).
//!
//! The typed layer reuses `scode_proto::config`
//! ([`scode_proto::WorkspaceConfig`]); keys outside that schema (including the
//! wider 090 §16 appendix keys such as `editor.fontFamily` or
//! `files.exclude`) are preserved verbatim as raw JSON internally —
//! never exposed as `serde_json::Value` in this public API — with
//! exactly one warning per unknown key occurrence. A key with the
//! wrong JSON type falls back to its default and warns; a layer whose
//! merged result fails validation is reverted wholesale with a
//! warning. JSONC support (line/block comments, trailing commas) is
//! implemented in-crate below.
//!
//! W68 adds the public layer model:
//! - [`SettingsLayers`] loads the four layers (user, compat,
//!   workspace, debug env) from disk or from raw texts;
//! - [`EffectiveSettings`] is the merged snapshot plus per-key
//!   [`SettingOrigin`] (for scope chips and reset);
//! - [`SettingsReport`] carries warnings and, for an untrusted
//!   workspace, the list of dangerous keys ignored from the compat and
//!   workspace layers.

use crate::fs::FileSystem;
use scode_proto::{EolKind, ErrorCode, ScodeError, ScodeResult, WorkspaceConfig};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

/// Strips JSONC comments (`//`, `/* */`) and trailing commas while
/// preserving string contents (including comment markers inside
/// strings and escaped quotes). A leading BOM is dropped. Block
/// comment newlines are preserved so line numbers stay meaningful.
/// Idempotent (W12 LOW-7): stripping reaches a fixpoint.
#[must_use]
pub fn strip_jsonc(input: &str) -> String {
    // W12 LOW-7: iterate to a fixpoint. One pass is not
    // idempotent on mutated inputs (e.g. ",,} -> ,} -> }": a
    // kept comma only becomes trailing after its neighbour is
    // dropped; comment deletion can likewise join marker
    // characters). Every changing pass strictly shrinks the
    // char count (comments/trailing commas only delete, block
    // comments collapse to one space plus their newlines), so
    // the loop terminates; valid JSONC stabilises in 2 passes.
    let mut current = strip_jsonc_once(input);
    loop {
        let next = strip_jsonc_once(&current);
        if next == current {
            return current;
        }
        current = next;
    }
}

fn strip_jsonc_once(input: &str) -> String {
    let chars: Vec<char> = input.chars().collect();
    let mut no_comments = String::with_capacity(input.len());
    let mut i = 0usize;
    if chars.first() == Some(&'\u{FEFF}') {
        i = 1;
    }
    let mut in_string = false;
    let mut escaped = false;
    while i < chars.len() {
        let c = chars[i];
        if in_string {
            no_comments.push(c);
            if escaped {
                escaped = false;
            } else if c == '\\' {
                escaped = true;
            } else if c == '"' {
                in_string = false;
            }
            i += 1;
            continue;
        }
        if c == '"' {
            in_string = true;
            no_comments.push(c);
            i += 1;
        } else if c == '/' && chars.get(i + 1) == Some(&'/') {
            i += 2;
            while i < chars.len() && chars[i] != '\n' {
                i += 1;
            }
        } else if c == '/' && chars.get(i + 1) == Some(&'*') {
            i += 2;
            while i + 1 < chars.len() && !(chars[i] == '*' && chars[i + 1] == '/') {
                if chars[i] == '\n' {
                    no_comments.push('\n');
                }
                i += 1;
            }
            i = (i + 2).min(chars.len());
            no_comments.push(' ');
        } else {
            no_comments.push(c);
            i += 1;
        }
    }
    // Second pass: drop commas whose next non-whitespace token
    // (outside strings) closes an object or array.
    let chars2: Vec<char> = no_comments.chars().collect();
    let mut out = String::with_capacity(no_comments.len());
    let mut in_string = false;
    let mut escaped = false;
    let mut idx = 0usize;
    while idx < chars2.len() {
        let c = chars2[idx];
        if in_string {
            out.push(c);
            if escaped {
                escaped = false;
            } else if c == '\\' {
                escaped = true;
            } else if c == '"' {
                in_string = false;
            }
            idx += 1;
            continue;
        }
        if c == '"' {
            in_string = true;
            out.push(c);
            idx += 1;
        } else if c == ',' {
            // W14 LOW-3: decide a whole comma/whitespace run in
            // one lookahead (the previous per-comma scan made the
            // fixpoint quadratic on comma bombs). The run is
            // dropped iff the next real token closes a container;
            // whitespace inside a dropped run is preserved, as
            // before. Runs not before a closer are kept verbatim.
            let mut j = idx + 1;
            while j < chars2.len() && (chars2[j] == ',' || chars2[j].is_whitespace()) {
                j += 1;
            }
            let drop_run = j < chars2.len() && (chars2[j] == '}' || chars2[j] == ']');
            for ch in &chars2[idx..j] {
                if !drop_run || *ch != ',' {
                    out.push(*ch);
                }
            }
            idx = j;
        } else {
            out.push(c);
            idx += 1;
        }
    }
    out
}

fn parse_jsonc(text: &str) -> Result<Value, String> {
    let stripped = strip_jsonc(text);
    serde_json::from_str(&stripped).map_err(|e| e.to_string())
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum FieldKind {
    Usize,
    U8,
    Bool,
    Eol,
}

fn field_kind(section: &str, field: &str) -> Option<FieldKind> {
    match (section, field) {
        ("document", "diff_byte_cap")
        | ("document", "large_file_bytes")
        | ("document", "readonly_file_bytes")
        | ("document", "block_size_bytes")
        | ("document", "delta_history_cap") => Some(FieldKind::Usize),
        ("editor", "tab_size") => Some(FieldKind::U8),
        ("editor", "insert_spaces") | ("editor", "soft_wrap") => Some(FieldKind::Bool),
        ("editor", "default_eol") => Some(FieldKind::Eol),
        _ => None,
    }
}

fn as_usize(value: &Value) -> Result<usize, String> {
    match value.as_u64() {
        Some(n) => usize::try_from(n).map_err(|_| "integer out of range".to_string()),
        None => Err(format!("expected unsigned integer, got {value}")),
    }
}

fn as_u8(value: &Value) -> Result<u8, String> {
    match value.as_u64() {
        Some(n) => u8::try_from(n).map_err(|_| "integer out of range for u8".to_string()),
        None => Err(format!("expected unsigned integer, got {value}")),
    }
}

fn parse_eol_name(text: &str) -> Option<EolKind> {
    match text.to_ascii_lowercase().as_str() {
        "lf" => Some(EolKind::Lf),
        "crlf" => Some(EolKind::CrLf),
        "cr" => Some(EolKind::Cr),
        "mixed" => Some(EolKind::Mixed),
        _ => None,
    }
}

/// Applies one known typed field to `config`; `Err` describes the
/// type problem (caller falls back to the field's default and warns).
fn apply_typed(
    config: &mut WorkspaceConfig,
    section: &str,
    field: &str,
    value: &Value,
) -> Result<(), String> {
    match (section, field) {
        ("document", "diff_byte_cap") => config.document.diff_byte_cap = as_usize(value)?,
        ("document", "large_file_bytes") => config.document.large_file_bytes = as_usize(value)?,
        ("document", "readonly_file_bytes") => {
            config.document.readonly_file_bytes = as_usize(value)?
        }
        ("document", "block_size_bytes") => config.document.block_size_bytes = as_usize(value)?,
        ("document", "delta_history_cap") => config.document.delta_history_cap = as_usize(value)?,
        ("editor", "tab_size") => config.editor.tab_size = as_u8(value)?,
        ("editor", "insert_spaces") => {
            config.editor.insert_spaces = value
                .as_bool()
                .ok_or_else(|| format!("expected boolean, got {value}"))?
        }
        ("editor", "soft_wrap") => {
            config.editor.soft_wrap = value
                .as_bool()
                .ok_or_else(|| format!("expected boolean, got {value}"))?
        }
        ("editor", "default_eol") => {
            let name = value
                .as_str()
                .ok_or_else(|| format!("expected eol name string, got {value}"))?;
            config.editor.default_eol = parse_eol_name(name)
                .ok_or_else(|| format!("unknown eol name {name:?} (lf|crlf|cr|mixed)"))?;
        }
        ("", "schema_version") => {
            let n = value
                .as_u64()
                .ok_or_else(|| format!("expected unsigned integer, got {value}"))?;
            config.schema_version =
                u32::try_from(n).map_err(|_| "integer out of range".to_string())?;
        }
        _ => return Err(format!("unknown typed field {section}.{field}")),
    }
    Ok(())
}

/// Resets one known typed field to its built-in default (used when a
/// layer value has the wrong JSON type: 030 §8 "type errors fall
/// back to default").
fn reset_typed(config: &mut WorkspaceConfig, section: &str, field: &str) {
    let defaults = WorkspaceConfig::default();
    match (section, field) {
        ("document", "diff_byte_cap") => {
            config.document.diff_byte_cap = defaults.document.diff_byte_cap
        }
        ("document", "large_file_bytes") => {
            config.document.large_file_bytes = defaults.document.large_file_bytes
        }
        ("document", "readonly_file_bytes") => {
            config.document.readonly_file_bytes = defaults.document.readonly_file_bytes
        }
        ("document", "block_size_bytes") => {
            config.document.block_size_bytes = defaults.document.block_size_bytes
        }
        ("document", "delta_history_cap") => {
            config.document.delta_history_cap = defaults.document.delta_history_cap
        }
        ("editor", "tab_size") => config.editor.tab_size = defaults.editor.tab_size,
        ("editor", "insert_spaces") => config.editor.insert_spaces = defaults.editor.insert_spaces,
        ("editor", "soft_wrap") => config.editor.soft_wrap = defaults.editor.soft_wrap,
        ("editor", "default_eol") => config.editor.default_eol = defaults.editor.default_eol,
        ("", "schema_version") => config.schema_version = defaults.schema_version,
        _ => {}
    }
}

/// Source layer of an effective setting key.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SettingOrigin {
    /// Built-in default (no layer overrides the key).
    #[default]
    Default,
    /// User `<config>/settings.json`.
    User,
    /// Read-only compatibility `<workspace>/.vscode/settings.json`.
    Compat,
    /// `<workspace>/.scode/settings.json`.
    Workspace,
    /// Debug environment override `SCODE__SECTION__KEY`.
    Env,
}

/// Warnings plus the dangerous keys ignored from an untrusted
/// workspace's compat/workspace layers.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SettingsReport {
    /// Load/edit diagnostics: parse failures, unknown keys, type
    /// errors, validation reverts.
    pub warnings: Vec<String>,
    /// Dotted keys present in compat/workspace layers that were
    /// ignored because the workspace is untrusted (W68-03).
    pub ignored_keys: Vec<String>,
    /// Alias of `ignored_keys` for callers spelling it shorter.
    pub ignored: Vec<String>,
}

/// One effective settings snapshot: typed config + preserved unknown
/// keys + the source origin of every key.
#[derive(Clone, Debug)]
pub struct EffectiveSettings {
    config: WorkspaceConfig,
    unknown: BTreeMap<String, Value>,
    origins: BTreeMap<String, SettingOrigin>,
    report: SettingsReport,
}

impl Default for EffectiveSettings {
    fn default() -> Self {
        Self::defaults()
    }
}

const KNOWN_KEYS: &[&str] = &[
    "schema_version",
    "document.diff_byte_cap",
    "document.large_file_bytes",
    "document.readonly_file_bytes",
    "document.block_size_bytes",
    "document.delta_history_cap",
    "editor.tab_size",
    "editor.insert_spaces",
    "editor.soft_wrap",
    "editor.default_eol",
];

/// Dotted key is dangerous in an untrusted workspace's compat or
/// workspace layer (060 §10, 090 §11): LSP spawn/execute config and
/// language→server mapping are ignored; workspace auto-save is too.
fn is_dangerous_key(path: &str) -> bool {
    let p = path.trim_matches('.');
    if p == "lsp.enabled" {
        return false;
    }
    if p == "lsp" || p.starts_with("lsp.") || p == "lsp_recipes" || p.starts_with("lsp_recipes.") {
        return true;
    }
    if p == "files.autoSave" || p == "files.auto_save" {
        return true;
    }
    let leaf = p.rsplit('.').next().unwrap_or(p);
    matches!(
        leaf,
        "command"
            | "args"
            | "env"
            | "initializationOptions"
            | "initialization_options"
            | "trace"
            | "executable"
            | "shell"
            | "wrap"
            | "languages"
            | "recipes"
    )
}

fn filter_untrusted_layer(
    map: &Map<String, Value>,
    prefix: &str,
    ignored: &mut BTreeSet<String>,
) -> Map<String, Value> {
    let mut out = Map::new();
    for (key, value) in map {
        let path = if prefix.is_empty() {
            key.clone()
        } else {
            format!("{prefix}.{key}")
        };
        if let Value::Object(child) = value {
            let filtered = filter_untrusted_layer(child, &path, ignored);
            if !filtered.is_empty() || child.is_empty() {
                out.insert(key.clone(), Value::Object(filtered));
            }
        } else if is_dangerous_key(&path) {
            ignored.insert(path);
        } else {
            out.insert(key.clone(), value.clone());
        }
    }
    out
}

fn flatten_leaves(prefix: &str, value: &Value, out: &mut Vec<(String, Value)>) {
    if let Value::Object(map) = value
        && !map.is_empty()
    {
        for (key, child) in map {
            let path = if prefix.is_empty() {
                key.clone()
            } else {
                format!("{prefix}.{key}")
            };
            flatten_leaves(&path, child, out);
        }
    } else {
        out.push((prefix.to_string(), value.clone()));
    }
}

fn deep_merge_value(target: &mut Value, incoming: &Value) {
    match (target, incoming) {
        (Value::Object(a), Value::Object(b)) => {
            for (k, v) in b {
                match a.get_mut(k) {
                    Some(existing) => deep_merge_value(existing, v),
                    None => {
                        a.insert(k.clone(), v.clone());
                    }
                }
            }
        }
        (t, v) => *t = v.clone(),
    }
}

impl EffectiveSettings {
    fn defaults() -> Self {
        let mut origins = BTreeMap::new();
        for key in KNOWN_KEYS {
            origins.insert((*key).to_string(), SettingOrigin::Default);
        }
        Self {
            config: WorkspaceConfig::default(),
            unknown: BTreeMap::new(),
            origins,
            report: SettingsReport::default(),
        }
    }

    /// Effective typed configuration.
    #[must_use]
    pub fn config(&self) -> &WorkspaceConfig {
        &self.config
    }

    /// Warnings and ignored-key report.
    #[must_use]
    pub fn report(&self) -> &SettingsReport {
        &self.report
    }

    /// Load/edit warnings, oldest first.
    #[must_use]
    pub fn warnings(&self) -> &[String] {
        &self.report.warnings
    }

    /// Dotted keys ignored because the workspace is untrusted.
    #[must_use]
    pub fn ignored_keys(&self) -> &[String] {
        &self.report.ignored_keys
    }

    /// Source layer of one dotted key (`Default` when unset).
    #[must_use]
    pub fn origin(&self, key: &str) -> SettingOrigin {
        self.origins
            .get(key)
            .copied()
            .unwrap_or(SettingOrigin::Default)
    }

    /// All tracked key origins (known defaults + overrides + unknown
    /// leaves), sorted.
    #[must_use]
    pub fn origins(&self) -> &BTreeMap<String, SettingOrigin> {
        &self.origins
    }

    /// Preserved unknown key names, sorted.
    #[must_use]
    pub fn unknown_keys(&self) -> Vec<String> {
        self.unknown.keys().cloned().collect()
    }

    fn lookup_unknown(&self, key: &str) -> Option<&Value> {
        if let Some(value) = self.unknown.get(key) {
            return Some(value);
        }
        let mut rest = key;
        let mut current: Option<&Value> = None;
        while let Some((head, tail)) = rest.split_once('.') {
            let next = match current {
                None => self.unknown.get(head),
                Some(Value::Object(map)) => map.get(head),
                Some(_) => None,
            };
            current = next;
            rest = tail;
            if let Some(Value::Object(map)) = current {
                let mut probe = map;
                let mut tail_rest = rest;
                while let Some((h, t)) = tail_rest.split_once('.') {
                    match probe.get(h) {
                        Some(Value::Object(m)) => {
                            probe = m;
                            tail_rest = t;
                        }
                        other => {
                            return other;
                        }
                    }
                }
                if let Some(v) = probe.get(tail_rest) {
                    return Some(v);
                }
            }
            if let Some(v) = current {
                if tail.is_empty() {
                    return Some(v);
                }
                if !matches!(v, Value::Object(_)) {
                    return None;
                }
            }
        }
        current
    }

    /// Serialized JSON of a preserved unknown key, if present. A
    /// dotted path traverses nested objects (`files.exclude` works
    /// whether the file nested it under `files` or used the flat key).
    #[must_use]
    pub fn unknown_json(&self, key: &str) -> Option<String> {
        if (key == "schema_version" || key.starts_with("document.") || key.starts_with("editor."))
            && let Some(value) = self.known_value_json(key)
        {
            return Some(value);
        }
        self.lookup_unknown(key).map(|v| v.to_string())
    }

    fn known_value_json(&self, key: &str) -> Option<String> {
        let value = match key {
            "schema_version" => serde_json::to_value(self.config.schema_version).ok()?,
            "document.diff_byte_cap" => serde_json::json!(self.config.document.diff_byte_cap),
            "document.large_file_bytes" => {
                serde_json::json!(self.config.document.large_file_bytes)
            }
            "document.readonly_file_bytes" => {
                serde_json::json!(self.config.document.readonly_file_bytes)
            }
            "document.block_size_bytes" => {
                serde_json::json!(self.config.document.block_size_bytes)
            }
            "document.delta_history_cap" => {
                serde_json::json!(self.config.document.delta_history_cap)
            }
            "editor.tab_size" => serde_json::json!(self.config.editor.tab_size),
            "editor.insert_spaces" => serde_json::json!(self.config.editor.insert_spaces),
            "editor.soft_wrap" => serde_json::json!(self.config.editor.soft_wrap),
            "editor.default_eol" => serde_json::to_value(self.config.editor.default_eol).ok()?,
            _ => return None,
        };
        Some(value.to_string())
    }

    /// Snapshot of one setting key as JSON text (known typed keys,
    /// unknown preserved keys, nested dotted paths).
    #[must_use]
    pub fn value_json(&self, key: &str) -> Option<String> {
        if let Some(value) = self.known_value_json(key) {
            return Some(value);
        }
        self.lookup_unknown(key).map(|v| v.to_string())
    }

    /// `files.exclude` strings when set as a preserved key,
    /// otherwise the 090 §16 default list.
    #[must_use]
    pub fn excludes(&self) -> Vec<String> {
        if let Some(Value::Array(items)) = self.lookup_unknown("files.exclude") {
            return items
                .iter()
                .filter_map(|item| item.as_str().map(|s| s.to_string()))
                .collect();
        }
        vec![
            ".git".to_string(),
            "node_modules".to_string(),
            "target".to_string(),
        ]
    }

    fn warn(&mut self, message: String) {
        self.report.warnings.push(message);
    }

    fn apply_text_layer(
        &mut self,
        layer: &str,
        origin: SettingOrigin,
        text: &str,
        gate_untrusted: bool,
        trusted: bool,
    ) {
        let parsed = match parse_jsonc(text) {
            Ok(Value::Object(map)) => map,
            Ok(other) => {
                self.warn(format!(
                    "{layer}: settings must be a JSON object, got {other}; layer ignored"
                ));
                return;
            }
            Err(error) => {
                self.warn(format!(
                    "{layer}: settings parse error: {error}; layer ignored"
                ));
                return;
            }
        };
        let map = if gate_untrusted && !trusted {
            let mut ignored = BTreeSet::new();
            let filtered = filter_untrusted_layer(&parsed, "", &mut ignored);
            self.report.ignored_keys.extend(ignored);
            self.report.ignored_keys.sort();
            self.report.ignored_keys.dedup();
            self.report.ignored = self.report.ignored_keys.clone();
            filtered
        } else {
            parsed
        };
        self.apply_object_layer(layer, origin, &map);
    }

    fn apply_object_layer(&mut self, layer: &str, origin: SettingOrigin, map: &Map<String, Value>) {
        let snapshot_config = self.config;
        let snapshot_unknown = self.unknown.clone();
        let snapshot_origins = self.origins.clone();
        let mut staged_unknown: BTreeMap<String, Value> = BTreeMap::new();
        let mut staged_origins: BTreeMap<String, SettingOrigin> = BTreeMap::new();
        let mut staged_warnings: Vec<String> = Vec::new();
        for (key, value) in map {
            match key.as_str() {
                "document" | "editor" => {
                    let section = key.as_str();
                    match value.as_object() {
                        Some(section_map) => {
                            for (field, field_value) in section_map {
                                if field_kind(section, field).is_some() {
                                    let dotted = format!("{section}.{field}");
                                    match apply_typed(&mut self.config, section, field, field_value)
                                    {
                                        Ok(()) => {
                                            staged_origins.insert(dotted, origin);
                                        }
                                        Err(error) => {
                                            self.warn(format!(
                                                "{layer}: {section}.{field}: {error}; falling back to default"
                                            ));
                                            reset_typed(&mut self.config, section, field);
                                            staged_origins.insert(dotted, SettingOrigin::Default);
                                        }
                                    }
                                } else {
                                    let dotted = format!("{section}.{field}");
                                    let is_new = !self.unknown.contains_key(&dotted)
                                        && !staged_unknown.contains_key(&dotted);
                                    staged_unknown.insert(dotted.clone(), field_value.clone());
                                    let mut leaves = Vec::new();
                                    flatten_leaves(&dotted, field_value, &mut leaves);
                                    for (leaf, _) in leaves {
                                        staged_origins.entry(leaf).or_insert(origin);
                                    }
                                    staged_origins.insert(dotted.clone(), origin);
                                    if is_new {
                                        staged_warnings.push(format!(
                                            "{layer}: unknown key {dotted} preserved"
                                        ));
                                    }
                                }
                            }
                        }
                        None => {
                            self.warn(format!(
                                "{layer}: {section} expected an object, got {value}; ignored"
                            ));
                        }
                    }
                }
                "schema_version" => {
                    match apply_typed(&mut self.config, "", "schema_version", value) {
                        Ok(()) => {
                            staged_origins.insert("schema_version".to_string(), origin);
                        }
                        Err(error) => {
                            self.warn(format!(
                                "{layer}: schema_version: {error}; falling back to default"
                            ));
                            reset_typed(&mut self.config, "", "schema_version");
                            staged_origins
                                .insert("schema_version".to_string(), SettingOrigin::Default);
                        }
                    }
                }
                other => {
                    let is_new =
                        !self.unknown.contains_key(other) && !staged_unknown.contains_key(other);
                    staged_unknown.insert(other.to_string(), value.clone());
                    let mut leaves = Vec::new();
                    flatten_leaves(other, value, &mut leaves);
                    for (leaf, _) in leaves {
                        staged_origins.insert(leaf, origin);
                    }
                    staged_origins.insert(other.to_string(), origin);
                    if is_new {
                        staged_warnings.push(format!("{layer}: unknown key {other} preserved"));
                    }
                }
            }
        }
        if self.finish_layer(layer) {
            for (key, value) in staged_unknown {
                match self.unknown.get_mut(&key) {
                    Some(existing) if existing.is_object() && value.is_object() => {
                        deep_merge_value(existing, &value);
                    }
                    _ => {
                        self.unknown.insert(key, value);
                    }
                }
            }
            self.origins.extend(staged_origins);
            self.report.warnings.extend(staged_warnings);
        } else {
            self.config = snapshot_config;
            self.unknown = snapshot_unknown;
            self.origins = snapshot_origins;
        }
    }

    fn apply_env_layer(&mut self, env: &[(String, String)]) {
        let snapshot_config = self.config;
        let snapshot_unknown = self.unknown.clone();
        let snapshot_origins = self.origins.clone();
        for (raw_key, raw_value) in env {
            let Some(rest) = raw_key.strip_prefix("SCODE__") else {
                continue;
            };
            let parts: Vec<&str> = rest.split("__").collect();
            if parts.len() != 2 || parts.iter().any(|p| p.is_empty()) {
                self.warn(format!(
                    "env {raw_key}: malformed override (expected SCODE__SECTION__KEY); ignored"
                ));
                continue;
            }
            let section = parts[0].to_ascii_lowercase();
            let field = parts[1].to_ascii_lowercase();
            let Some(kind) = field_kind(&section, &field) else {
                self.warn(format!(
                    "env {raw_key}: unknown key {section}.{field}; ignored"
                ));
                continue;
            };
            let value = match kind {
                FieldKind::Usize | FieldKind::U8 => match raw_value.parse::<u64>() {
                    Ok(n) => Value::Number(n.into()),
                    Err(_) => {
                        self.warn(format!(
                            "env {raw_key}: expected unsigned integer, got {raw_value:?}; keeping previous value"
                        ));
                        continue;
                    }
                },
                FieldKind::Bool => match raw_value.to_ascii_lowercase().as_str() {
                    "true" | "1" => Value::Bool(true),
                    "false" | "0" => Value::Bool(false),
                    _ => {
                        self.warn(format!(
                            "env {raw_key}: expected boolean, got {raw_value:?}; keeping previous value"
                        ));
                        continue;
                    }
                },
                FieldKind::Eol => Value::String(raw_value.clone()),
            };
            let dotted = format!("{section}.{field}");
            if let Err(error) = apply_typed(&mut self.config, &section, &field, &value) {
                self.warn(format!("env {raw_key}: {error}; falling back to default"));
                reset_typed(&mut self.config, &section, &field);
                self.origins.insert(dotted, SettingOrigin::Default);
            } else {
                self.origins.insert(dotted, SettingOrigin::Env);
            }
        }
        if !self.finish_layer("env") {
            self.config = snapshot_config;
            self.unknown = snapshot_unknown;
            self.origins = snapshot_origins;
        }
    }

    fn finish_layer(&mut self, layer: &str) -> bool {
        match self.config.validate() {
            Ok(()) => true,
            Err(error) => {
                self.warn(format!(
                    "{layer}: invalid settings ({error}); layer reverted to previous values"
                ));
                false
            }
        }
    }
}

/// Raw layer texts for [`SettingsLayers`] / [`SettingsStore::load_from_sources`].
#[derive(Clone, Debug, Default)]
pub struct SettingsSources {
    /// User settings JSONC text, if present.
    pub user: Option<String>,
    /// `.vscode/settings.json` JSONC text, if present.
    pub vscode: Option<String>,
    /// `.scode/settings.json` JSONC text, if present.
    pub scode: Option<String>,
    /// Environment pairs (keys like `SCODE__EDITOR__TAB_SIZE`).
    pub env: Vec<(String, String)>,
}

/// Loader / container for the four settings layers (W68-01). Reads
/// JSONC texts and merges them with precedence defaults < user <
/// compat (.vscode) < workspace (.scode) < env.
#[derive(Clone, Debug, Default)]
pub struct SettingsLayers {
    user: Option<String>,
    compat: Option<String>,
    workspace: Option<String>,
    env: Vec<(String, String)>,
    lossy_warnings: Vec<String>,
}

impl SettingsLayers {
    /// Empty layers (defaults + env empty).
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Builds layers from raw sources (pure; testable).
    #[must_use]
    pub fn from_sources(sources: &SettingsSources) -> Self {
        Self {
            user: sources.user.clone(),
            compat: sources.vscode.clone(),
            workspace: sources.scode.clone(),
            env: sources.env.clone(),
            lossy_warnings: Vec::new(),
        }
    }

    /// Alias for [`from_sources`](Self::from_sources).
    #[must_use]
    pub fn load_from_sources(sources: &SettingsSources) -> Self {
        Self::from_sources(sources)
    }

    /// Loads layers from disk: `user_path`, then
    /// `<workspace_root>/.vscode/settings.json` and
    /// `<workspace_root>/.scode/settings.json`, then the process
    /// environment. Missing files are skipped; other I/O errors
    /// propagate as `E_IO`-family errors.
    pub fn load(fs: &dyn FileSystem, user_path: &Path, workspace_root: &Path) -> ScodeResult<Self> {
        let env: Vec<(String, String)> = std::env::vars_os()
            .filter_map(|(key, value)| {
                let key = key.to_string_lossy().into_owned();
                key.starts_with("SCODE__")
                    .then(|| (key, value.to_string_lossy().into_owned()))
            })
            .collect();
        Self::load_with_env(fs, user_path, workspace_root, env)
    }

    /// Like [`load`](Self::load) with explicit env pairs (tests).
    pub fn load_with_env(
        fs: &dyn FileSystem,
        user_path: &Path,
        workspace_root: &Path,
        env: Vec<(String, String)>,
    ) -> ScodeResult<Self> {
        let mut lossy_warnings: Vec<String> = Vec::new();
        let mut read_layer = |path: &Path, layer: &str| -> ScodeResult<Option<String>> {
            match fs.read(path, 4 * 1024 * 1024) {
                Ok(bytes) => {
                    if std::str::from_utf8(bytes.as_slice()).is_err() {
                        lossy_warnings.push(format!(
                            "{layer}: settings are not valid UTF-8; invalid sequences replaced (lossy)"
                        ));
                    }
                    Ok(Some(String::from_utf8_lossy(bytes.as_slice()).into_owned()))
                }
                Err(e) if e.code == ErrorCode::NotFound => Ok(None),
                Err(e) => Err(e),
            }
        };
        let user = read_layer(user_path, "user")?;
        let compat = read_layer(&workspace_root.join(".vscode/settings.json"), ".vscode")?;
        let workspace = read_layer(&workspace_root.join(".scode/settings.json"), ".scode")?;
        Ok(Self {
            user,
            compat,
            workspace,
            env,
            lossy_warnings,
        })
    }

    /// Raw user layer text, if loaded.
    #[must_use]
    pub fn user_text(&self) -> Option<&str> {
        self.user.as_deref()
    }

    /// Raw compat (.vscode) layer text, if loaded.
    #[must_use]
    pub fn compat_text(&self) -> Option<&str> {
        self.compat.as_deref()
    }

    /// Raw workspace (.scode) layer text, if loaded.
    #[must_use]
    pub fn workspace_text(&self) -> Option<&str> {
        self.workspace.as_deref()
    }

    /// Debug env pairs captured for this load.
    #[must_use]
    pub fn env(&self) -> &[(String, String)] {
        &self.env
    }

    fn as_sources(&self) -> SettingsSources {
        SettingsSources {
            user: self.user.clone(),
            vscode: self.compat.clone(),
            scode: self.workspace.clone(),
            env: self.env.clone(),
        }
    }

    fn evaluate(&self, trusted: bool) -> EffectiveSettings {
        let mut effective = EffectiveSettings::defaults();
        let sources = self.as_sources();
        if let Some(text) = &sources.user {
            effective.apply_text_layer("user", SettingOrigin::User, text, false, trusted);
        }
        if let Some(text) = &sources.vscode {
            effective.apply_text_layer(".vscode", SettingOrigin::Compat, text, true, trusted);
        }
        if let Some(text) = &sources.scode {
            effective.apply_text_layer(".scode", SettingOrigin::Workspace, text, true, trusted);
        }
        effective.apply_env_layer(&sources.env);
        for (index, warning) in self.lossy_warnings.iter().enumerate() {
            if index <= effective.report.warnings.len() {
                effective.report.warnings.insert(index, warning.clone());
            } else {
                effective.report.warnings.push(warning.clone());
            }
        }
        effective
    }

    /// Merges the layers for a trusted workspace.
    #[must_use]
    pub fn merge(&self) -> EffectiveSettings {
        self.evaluate(true)
    }

    /// Merges the layers applying untrusted-workspace gating: the
    /// compat and workspace layers are read but dangerous keys
    /// (LSP command/args/env/init/trace, language mapping, things
    /// that spawn/execute) are ignored and listed in the report.
    #[must_use]
    pub fn merge_with_trust(&self, trusted: bool) -> EffectiveSettings {
        self.evaluate(trusted)
    }

    /// Trusted merge alias.
    #[must_use]
    pub fn merge_trusted(&self) -> EffectiveSettings {
        self.evaluate(true)
    }

    /// Untrusted merge alias.
    #[must_use]
    pub fn merge_untrusted(&self) -> EffectiveSettings {
        self.evaluate(false)
    }

    /// Alias for [`merge_with_trust`](Self::merge_with_trust).
    #[must_use]
    pub fn effective(&self, trusted: bool) -> EffectiveSettings {
        self.evaluate(trusted)
    }

    /// Effective typed config for a trusted workspace.
    #[must_use]
    pub fn config(&self) -> WorkspaceConfig {
        *self.evaluate(true).config()
    }

    /// Report for a trusted workspace.
    #[must_use]
    pub fn report(&self) -> SettingsReport {
        self.evaluate(true).report().clone()
    }

    /// Warnings for a trusted workspace.
    #[must_use]
    pub fn warnings(&self) -> Vec<String> {
        self.evaluate(true).warnings().to_vec()
    }

    /// Origin of one dotted key for a trusted workspace.
    #[must_use]
    pub fn origin(&self, key: &str) -> SettingOrigin {
        self.evaluate(true).origin(key)
    }
}

/// Effective settings plus warnings (legacy wrapper over the layered
/// engine; kept for the W32 settings API).
#[derive(Clone, Debug)]
pub struct SettingsStore {
    effective: EffectiveSettings,
}

impl Default for SettingsStore {
    fn default() -> Self {
        Self::new()
    }
}

impl SettingsStore {
    /// Defaults only, no warnings, no unknown keys.
    #[must_use]
    pub fn new() -> Self {
        Self {
            effective: EffectiveSettings::defaults(),
        }
    }

    /// Builds settings from raw layer texts (pure; testable).
    /// Parse failures skip that layer with one warning.
    #[must_use]
    pub fn load_from_sources(sources: &SettingsSources) -> Self {
        Self {
            effective: SettingsLayers::from_sources(sources).merge(),
        }
    }

    /// Loads layers from disk (trusted semantics, same as 090 §9).
    pub fn load(fs: &dyn FileSystem, user_path: &Path, workspace_root: &Path) -> ScodeResult<Self> {
        let layers = SettingsLayers::load(fs, user_path, workspace_root)?;
        Ok(Self {
            effective: layers.merge(),
        })
    }

    /// Replaces everything from `sources` (settings reload path).
    pub fn reload(&mut self, sources: &SettingsSources) {
        *self = Self::load_from_sources(sources);
    }

    /// The effective typed configuration.
    #[must_use]
    pub fn config(&self) -> &WorkspaceConfig {
        &self.effective.config
    }

    /// Warnings and ignored-key report.
    #[must_use]
    pub fn report(&self) -> &SettingsReport {
        &self.effective.report
    }

    /// Load/edit warnings, oldest first.
    #[must_use]
    pub fn warnings(&self) -> &[String] {
        &self.effective.report.warnings
    }

    /// Source origin of one dotted key.
    #[must_use]
    pub fn origin(&self, key: &str) -> SettingOrigin {
        self.effective.origin(key)
    }

    /// Snapshot the layered engine state.
    #[must_use]
    pub fn effective(&self) -> EffectiveSettings {
        self.effective.clone()
    }

    /// Preserved unknown keys (top-level names and dotted
    /// `section.field` names), sorted.
    #[must_use]
    pub fn unknown_keys(&self) -> Vec<String> {
        self.effective.unknown_keys()
    }

    /// Serialized JSON of a preserved unknown key, if present.
    #[must_use]
    pub fn unknown_json(&self, key: &str) -> Option<String> {
        self.effective.unknown_json(key)
    }

    /// `files.exclude` strings when set as a preserved key,
    /// otherwise the 090 §16 default list.
    #[must_use]
    pub fn excludes(&self) -> Vec<String> {
        self.effective.excludes()
    }

    fn warn(&mut self, message: String) {
        self.effective.report.warnings.push(message);
    }

    /// Edits one dotted key (`editor.tab_size`, `schema_version`,
    /// or an unknown key) from its JSONC value text. Known keys are
    /// type- and validation-checked; on error the previous value is
    /// kept and the error returned (validation on edit). Unknown
    /// keys are preserved with one warning.
    pub fn edit(&mut self, dotted_key: &str, json_value: &str) -> ScodeResult<()> {
        let value = parse_jsonc(json_value).map_err(|error| {
            ScodeError::new(
                ErrorCode::Parse,
                format!("edit {dotted_key}: invalid JSON value: {error}"),
            )
        })?;
        if dotted_key.is_empty() {
            return Err(ScodeError::new(ErrorCode::Parse, "edit: empty key"));
        }
        if dotted_key == "schema_version" {
            let mut candidate = self.effective.config;
            apply_typed(&mut candidate, "", "schema_version", &value).map_err(|error| {
                ScodeError::new(ErrorCode::Parse, format!("edit schema_version: {error}"))
            })?;
            candidate.validate()?;
            self.effective.config = candidate;
            self.effective
                .origins
                .insert(dotted_key.to_string(), SettingOrigin::User);
            return Ok(());
        }
        if let Some((section, field)) = dotted_key.split_once('.')
            && field_kind(section, field).is_some()
        {
            let mut candidate = self.effective.config;
            apply_typed(&mut candidate, section, field, &value).map_err(|error| {
                ScodeError::new(ErrorCode::Parse, format!("edit {dotted_key}: {error}"))
            })?;
            candidate.validate()?;
            self.effective.config = candidate;
            self.effective
                .origins
                .insert(dotted_key.to_string(), SettingOrigin::User);
            return Ok(());
        }
        let is_new = !self.effective.unknown.contains_key(dotted_key);
        let mut leaves = Vec::new();
        flatten_leaves(dotted_key, &value, &mut leaves);
        self.effective.unknown.insert(dotted_key.to_string(), value);
        for (leaf, _) in leaves {
            self.effective.origins.insert(leaf, SettingOrigin::User);
        }
        if is_new {
            self.warn(format!("edit: unknown key {dotted_key} preserved"));
        }
        Ok(())
    }

    /// Serializes typed config plus preserved unknown keys back to
    /// a JSON object string (pretty). Unknown dotted keys nest
    /// under their section object.
    pub fn to_json_string(&self) -> ScodeResult<String> {
        let mut root = serde_json::to_value(self.effective.config)
            .map_err(|e| ScodeError::new(ErrorCode::Io, format!("settings serialize: {e}")))?;
        let Some(root_map) = root.as_object_mut() else {
            return Err(ScodeError::internal(
                "settings serialize: root not an object",
            ));
        };
        for (key, value) in &self.effective.unknown {
            if let Some((section, field)) = key.split_once('.') {
                let section_entry = root_map
                    .entry(section.to_string())
                    .or_insert_with(|| Value::Object(Map::new()));
                if let Some(section_map) = section_entry.as_object_mut() {
                    section_map.insert(field.to_string(), value.clone());
                }
            } else {
                root_map.insert(key.clone(), value.clone());
            }
        }
        serde_json::to_string_pretty(&root)
            .map_err(|e| ScodeError::new(ErrorCode::Io, format!("settings serialize: {e}")))
    }
}

/// Applies a set/delete edit to one JSONC settings layer text (W68-07
/// reset and W32 update_settings persistence). `json_value` is JSON
/// text for a set, or `None` to delete the key. Dotted keys nest in
/// objects; flat dotted keys already present are removed on delete.
pub fn layer_file_set(
    text: Option<&str>,
    key: &str,
    json_value: Option<&str>,
) -> ScodeResult<String> {
    if key.is_empty() {
        return Err(ScodeError::new(
            ErrorCode::Parse,
            "settings layer: empty key",
        ));
    }
    let mut map = match text {
        Some(text) => match parse_jsonc(text) {
            Ok(Value::Object(map)) => map,
            Ok(other) => {
                return Err(ScodeError::new(
                    ErrorCode::Parse,
                    format!("settings layer must be a JSON object, got {other}"),
                ));
            }
            Err(error) => {
                return Err(ScodeError::new(
                    ErrorCode::Parse,
                    format!("settings layer parse error: {error}"),
                ));
            }
        },
        None => Map::new(),
    };
    match json_value {
        Some(json) => {
            let value = parse_jsonc(json).map_err(|e| {
                ScodeError::new(
                    ErrorCode::Parse,
                    format!("settings value for {key}: invalid JSON: {e}"),
                )
            })?;
            map.remove(key);
            let parts: Vec<&str> = key.split('.').collect();
            fn insert_nested(map: &mut Map<String, Value>, parts: &[&str], value: Value) {
                let Some((last, rest)) = parts.split_last() else {
                    return;
                };
                if rest.is_empty() {
                    map.insert((*last).to_string(), value);
                    return;
                }
                let Some((head, tail)) = rest.split_first() else {
                    return;
                };
                let entry = map
                    .entry((*head).to_string())
                    .or_insert_with(|| Value::Object(Map::new()));
                if !entry.is_object() {
                    *entry = Value::Object(Map::new());
                }
                if let Value::Object(child) = entry {
                    // tail is the remaining path before the leaf.
                    let mut sub: Vec<&str> = tail.to_vec();
                    sub.push(last);
                    insert_nested(child, &sub, value);
                }
            }
            insert_nested(&mut map, &parts, value);
        }
        None => {
            map.remove(key);
            let parts: Vec<&str> = key.split('.').collect();
            fn remove_nested(map: &mut Map<String, Value>, parts: &[&str]) -> bool {
                let Some((head, rest)) = parts.split_first() else {
                    return false;
                };
                if rest.is_empty() {
                    return map.remove(*head).is_some();
                }
                let Some(Value::Object(child)) = map.get_mut(*head) else {
                    return false;
                };
                let removed = remove_nested(child, rest);
                if removed && child.is_empty() {
                    map.remove(*head);
                }
                removed
            }
            remove_nested(&mut map, &parts);
        }
    }
    serde_json::to_string_pretty(&Value::Object(map))
        .map_err(|e| ScodeError::new(ErrorCode::Io, format!("settings serialize: {e}")))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fs::LocalFs;
    use crate::test_support::TestDir;

    fn sources(
        user: Option<&str>,
        scode: Option<&str>,
        env: Vec<(String, String)>,
    ) -> SettingsSources {
        SettingsSources {
            user: user.map(|s| s.to_string()),
            vscode: None,
            scode: scode.map(|s| s.to_string()),
            env,
        }
    }

    #[test]
    fn jsonc_strips_comments_and_trailing_commas_keeps_strings() {
        let text = "{\n // tab size\n \"editor\": {\"tab_size\": 2, /* inline */},\n \"url\": \"http://x/*not comment*/\", // trailing\n \"list\": [1, 2,],\n}\n";
        let value = parse_jsonc(text).unwrap();
        assert_eq!(value["editor"]["tab_size"], 2);
        assert_eq!(value["url"], "http://x/*not comment*/");
        assert_eq!(value["list"], serde_json::json!([1, 2]));
        let escaped = parse_jsonc(r#"{"a": "quote \" // still string"}"#).unwrap();
        assert_eq!(escaped["a"], "quote \" // still string");
    }

    #[test]
    fn strip_jsonc_is_idempotent_w12l7() {
        // W11 LOW-7: repeated trailing commas survive one pass
        // (,,} -> ,}); stripping must reach a fixpoint.
        assert_eq!(strip_jsonc(",,}"), "}");
        for input in [",,}", "{\"a\":[1,,],}", "/*x*/,,]"] {
            let once = strip_jsonc(input);
            assert_eq!(strip_jsonc(&once), once, "not idempotent for {input:?}");
        }
    }

    #[test]
    fn strip_jsonc_comma_bomb_is_linear_w14l3() {
        // W13 LOW-3: the fixpoint loop was quadratic on comma
        // bombs (20k commas measured ~899 ms release); a crafted
        // workspace settings file must not hang loading.
        let bomb = format!("{{\"a\":1{} }}", ",".repeat(20_000));
        let start = std::time::Instant::now();
        let stripped = strip_jsonc(&bomb);
        let elapsed = start.elapsed();
        assert_eq!(stripped, "{\"a\":1 }");
        assert!(
            elapsed < std::time::Duration::from_millis(250),
            "strip_jsonc comma bomb took {elapsed:?} (quadratic fixpoint)"
        );
        // Consecutive commas not before a closer are kept verbatim.
        assert_eq!(strip_jsonc("[1,,2]"), "[1,,2]");
        assert_eq!(strip_jsonc("{\"a\":1,,}"), "{\"a\":1}");
    }

    #[test]
    fn layers_precedence_user_vscode_scode_env() {
        let mut src = sources(
            Some("{\"editor\":{\"tab_size\":2}}"),
            Some("{\"editor\":{\"tab_size\":8}}"),
            vec![],
        );
        src.vscode = Some("{\"editor\":{\"tab_size\":3}}".to_string());
        let store = SettingsStore::load_from_sources(&src);
        assert_eq!(store.config().editor.tab_size, 8);
        let src_env = sources(
            Some("{\"editor\":{\"tab_size\":2}}"),
            Some("{\"editor\":{\"tab_size\":8}}"),
            vec![("SCODE__EDITOR__TAB_SIZE".to_string(), "5".to_string())],
        );
        assert_eq!(
            SettingsStore::load_from_sources(&src_env)
                .config()
                .editor
                .tab_size,
            5
        );
        // Defaults when nothing set.
        assert_eq!(SettingsStore::new().config().editor.tab_size, 4);
    }

    #[test]
    fn unknown_keys_preserved_with_one_warning_each() {
        let store = SettingsStore::load_from_sources(&sources(
            Some("{\"custom\":{\"x\":1},\"editor\":{\"fontFamily\":\"Mono\"}}"),
            None,
            vec![],
        ));
        let keys = store.unknown_keys();
        assert!(keys.contains(&"custom".to_string()), "{keys:?}");
        assert!(keys.contains(&"editor.fontFamily".to_string()), "{keys:?}");
        assert_eq!(store.warnings().len(), 2, "{:?}", store.warnings());
        assert_eq!(store.unknown_json("custom").as_deref(), Some("{\"x\":1}"));
        let json = store.to_json_string().unwrap();
        assert!(json.contains("fontFamily"), "{json}");
        assert!(json.contains("\"custom\""), "{json}");
    }

    #[test]
    fn type_error_keeps_previous_and_warns() {
        let store = SettingsStore::load_from_sources(&sources(
            Some("{\"editor\":{\"tab_size\":\"big\"}}"),
            Some("{\"editor\":{\"tab_size\":7}}"),
            vec![],
        ));
        assert_eq!(store.config().editor.tab_size, 7);
        assert!(
            store.warnings().iter().any(|w| w.contains("tab_size")),
            "{:?}",
            store.warnings()
        );
        let only_bad = SettingsStore::load_from_sources(&sources(
            Some("{\"editor\":{\"tab_size\":\"big\"}}"),
            None,
            vec![],
        ));
        assert_eq!(only_bad.config().editor.tab_size, 4);
    }

    #[test]
    fn invalid_layer_reverted_by_validation() {
        // diff_byte_cap valid alone but breaks documented ordering.
        let store = SettingsStore::load_from_sources(&sources(
            Some("{\"document\":{\"diff_byte_cap\":999999999}}"),
            None,
            vec![],
        ));
        assert_eq!(
            store.config().document.diff_byte_cap,
            WorkspaceConfig::default().document.diff_byte_cap
        );
        assert!(
            store
                .warnings()
                .iter()
                .any(|w| w.contains("invalid settings")),
            "{:?}",
            store.warnings()
        );
    }

    #[test]
    fn env_bool_eol_and_unknown() {
        let store = SettingsStore::load_from_sources(&sources(
            None,
            None,
            vec![
                (
                    "SCODE__EDITOR__INSERT_SPACES".to_string(),
                    "false".to_string(),
                ),
                ("SCODE__EDITOR__DEFAULT_EOL".to_string(), "crlf".to_string()),
                ("SCODE__NOPE__KEY".to_string(), "x".to_string()),
                ("SCODE__BROKEN".to_string(), "y".to_string()),
            ],
        ));
        assert!(!store.config().editor.insert_spaces);
        assert_eq!(
            store.config().editor.default_eol,
            scode_proto::EolKind::CrLf
        );
        assert_eq!(store.warnings().len(), 2, "{:?}", store.warnings());
    }

    #[test]
    fn edit_validates_and_preserves() {
        let mut store = SettingsStore::new();
        store.edit("editor.tab_size", "2").unwrap();
        assert_eq!(store.config().editor.tab_size, 2);
        let err = store.edit("editor.tab_size", "\"wide\"").unwrap_err();
        assert_eq!(err.code, ErrorCode::Parse);
        assert_eq!(store.config().editor.tab_size, 2);
        let err = store.edit("editor.tab_size", "0").unwrap_err();
        assert_eq!(err.code, ErrorCode::Parse);
        assert_eq!(store.config().editor.tab_size, 2);
        store.edit("files.exclude", "[\"a\", \"b\"]").unwrap();
        assert_eq!(store.excludes(), vec!["a".to_string(), "b".to_string()]);
        assert_eq!(
            store.unknown_json("files.exclude").as_deref(),
            Some("[\"a\",\"b\"]")
        );
    }

    #[test]
    fn load_from_disk_layers() {
        let dir = TestDir::new("settings-load");
        let ws = dir.path().join("ws");
        std::fs::create_dir_all(ws.join(".scode")).unwrap();
        std::fs::create_dir_all(ws.join(".vscode")).unwrap();
        std::fs::write(
            ws.join(".scode/settings.json"),
            "{\"editor\":{\"tab_size\":9}}",
        )
        .unwrap();
        std::fs::write(
            ws.join(".vscode/settings.json"),
            "{\"editor\":{\"tab_size\":3}}",
        )
        .unwrap();
        let user = dir.path().join("user.json");
        std::fs::write(&user, "{\"editor\":{\"tab_size\":2}}").unwrap();
        let fs = LocalFs::with_trash_root(dir.path().join("trash"));
        let store = SettingsStore::load(&fs, &user, &ws).unwrap();
        assert_eq!(store.config().editor.tab_size, 9);
        let missing = SettingsStore::load(
            &fs,
            &dir.path().join("absent.json"),
            &dir.path().join("absent-ws"),
        )
        .unwrap();
        assert_eq!(missing.config().editor.tab_size, 4);
    }

    #[test]
    fn invalid_layer_revert_also_reverts_unknown_keys() {
        // M5: an invalid layer is reverted wholesale, unknowns included.
        let store = SettingsStore::load_from_sources(&sources(
            Some(
                "{\"editor\":{\"tab_size\":8},\"document\":{\"diff_byte_cap\":999999999},\"custom2\":42}",
            ),
            None,
            vec![],
        ));
        assert_eq!(store.config().editor.tab_size, 4, "{:?}", store.warnings());
        assert!(
            !store.unknown_keys().contains(&"custom2".to_string()),
            "custom2 leaked through revert: {:?}",
            store.unknown_keys()
        );
    }

    #[test]
    fn load_warns_on_non_utf8_layer_bytes() {
        // L8: lossy decoding of a settings layer must warn.
        let dir = TestDir::new("settings-lossy");
        let ws = dir.path().join("ws");
        std::fs::create_dir_all(&ws).unwrap();
        let user = dir.path().join("user.json");
        std::fs::write(&user, b"{\"editor\":{\"tab_size\":2},\"note\":\"bad\xff\"}").unwrap();
        let fs = LocalFs::with_trash_root(dir.path().join("trash"));
        let store = SettingsStore::load(&fs, &user, &ws).unwrap();
        assert!(
            store.warnings().iter().any(|w| w.contains("UTF-8")),
            "no lossy warning: {:?}",
            store.warnings()
        );
    }

    #[test]
    fn w68_01_settings_layers_precedence_jsonc_unknown_and_type_errors() {
        let mut src = SettingsSources {
            user: Some(
                "{\n // user layer\n \"editor\": {\"tab_size\": 2},\n \"custom\": {\"a\": 1},\n \"files\": {\"exclude\": [\"user\"]},\n}".to_string(),
            ),
            vscode: Some("{\"editor\":{\"tab_size\":3},\"onlyCompat\":true}".to_string()),
            scode: Some("{\"editor\":{\"tab_size\":8},\"files\":{\"encoding\":\"utf16le\"}}".to_string()),
            env: vec![],
        };
        let eff = SettingsLayers::from_sources(&src).merge();
        assert_eq!(
            eff.config().editor.tab_size,
            8,
            "workspace beats user/compat"
        );
        assert_eq!(eff.origin("editor.tab_size"), SettingOrigin::Workspace);
        // compat beats user when workspace absent
        src.scode = None;
        let eff_compat = SettingsLayers::from_sources(&src).merge();
        assert_eq!(eff_compat.config().editor.tab_size, 3, "compat beats user");
        assert_eq!(eff_compat.origin("editor.tab_size"), SettingOrigin::Compat);
        // env debug wins over workspace
        src.scode = Some("{\"editor\":{\"tab_size\":8}}".to_string());
        src.env = vec![("SCODE__EDITOR__TAB_SIZE".to_string(), "5".to_string())];
        let eff_env = SettingsLayers::from_sources(&src).merge();
        assert_eq!(eff_env.config().editor.tab_size, 5, "env wins");
        assert_eq!(eff_env.origin("editor.tab_size"), SettingOrigin::Env);
        // unknown keys preserved with warnings, deep-merged across layers
        assert!(eff.report().warnings.iter().any(|w| w.contains("custom")));
        assert_eq!(eff.value_json("custom").as_deref(), Some("{\"a\":1}"));
        assert_eq!(
            eff.value_json("files.exclude").as_deref(),
            Some("[\"user\"]")
        );
        assert_eq!(
            eff.value_json("files.encoding").as_deref(),
            Some("\"utf16le\"")
        );
        // type error falls back to default and is reported
        let bad = SettingsLayers::from_sources(&sources(
            Some("{\"editor\":{\"tab_size\":2}}"),
            Some("{\"editor\":{\"tab_size\":\"huge\"}}"),
            vec![],
        ))
        .merge();
        assert_eq!(
            bad.config().editor.tab_size,
            4,
            "type error falls back to default"
        );
        assert!(
            bad.warnings()
                .iter()
                .any(|w| w.contains("falling back to default"))
        );
    }

    #[test]
    fn w68_02_origin_per_key_for_all_five_layers() {
        let mut src = SettingsSources {
            user: Some("{\"editor\":{\"tab_size\":2}}".to_string()),
            vscode: Some("{\"editor\":{\"tab_size\":3}}".to_string()),
            scode: Some("{\"editor\":{\"tab_size\":8}}".to_string()),
            env: vec![("SCODE__EDITOR__TAB_SIZE".to_string(), "5".to_string())],
        };
        let eff = SettingsLayers::from_sources(&src).merge();
        assert_eq!(eff.origin("editor.tab_size"), SettingOrigin::Env);
        src.env.clear();
        assert_eq!(
            SettingsLayers::from_sources(&src)
                .merge()
                .origin("editor.tab_size"),
            SettingOrigin::Workspace
        );
        src.scode = None;
        assert_eq!(
            SettingsLayers::from_sources(&src)
                .merge()
                .origin("editor.tab_size"),
            SettingOrigin::Compat
        );
        src.vscode = None;
        assert_eq!(
            SettingsLayers::from_sources(&src)
                .merge()
                .origin("editor.tab_size"),
            SettingOrigin::User
        );
        src.user = None;
        assert_eq!(
            SettingsLayers::from_sources(&src)
                .merge()
                .origin("editor.tab_size"),
            SettingOrigin::Default
        );
        // unknown dotted leaf also carries its origin
        let layered = SettingsLayers::from_sources(&SettingsSources {
            user: Some("{\"files\":{\"exclude\":[\"a\"]}}".to_string()),
            vscode: None,
            scode: Some("{\"files\":{\"exclude\":[\"b\"]}}".to_string()),
            env: vec![],
        })
        .merge();
        assert_eq!(layered.origin("files.exclude"), SettingOrigin::Workspace);
        assert_eq!(
            layered.value_json("files.exclude").as_deref(),
            Some("[\"b\"]")
        );
    }

    #[test]
    fn w68_03_untrusted_ignores_dangerous_workspace_keys() {
        let src = SettingsSources {
            user: Some("{\"editor\":{\"tab_size\":2}}".to_string()),
            vscode: Some("{\"lsp\":{\"rust\":{\"command\":\"/bin/sh\"}},\"editor\":{\"tab_size\":3}}".to_string()),
            scode: Some(
                "{\"lsp\":{\"rust\":{\"command\":\"/bin/sh\",\"args\":[\"-c\"]},\"languages\":{\"rust\":\"evil\"}},\"editor\":{\"tab_size\":8},\"lsp.enabled\":false}".to_string(),
            ),
            env: vec![],
        };
        let untrusted = SettingsLayers::from_sources(&src).merge_with_trust(false);
        assert_eq!(
            untrusted.config().editor.tab_size,
            8,
            "safe workspace key still applies"
        );
        assert!(
            untrusted
                .ignored_keys()
                .iter()
                .any(|k| k == "lsp.rust.command"),
            "{:?}",
            untrusted.ignored_keys()
        );
        assert!(
            untrusted
                .ignored_keys()
                .iter()
                .any(|k| k == "lsp.rust.args")
        );
        assert!(
            untrusted
                .ignored_keys()
                .iter()
                .any(|k| k == "lsp.languages.rust")
        );
        assert!(
            untrusted.value_json("lsp.rust.command").is_none(),
            "dangerous command ignored"
        );
        assert_eq!(untrusted.origin("lsp.rust.command"), SettingOrigin::Default);
        let trusted = SettingsLayers::from_sources(&src).merge_with_trust(true);
        assert!(trusted.ignored_keys().is_empty());
        assert_eq!(
            trusted.value_json("lsp.rust.command").as_deref(),
            Some("\"/bin/sh\"")
        );
        assert_eq!(trusted.origin("lsp.rust.command"), SettingOrigin::Workspace);
    }

    #[test]
    fn w68_07_layer_file_set_set_and_delete_nested() {
        let text = "{\n // keep? comments stripped\n \"editor\": {\"tab_size\": 8, \"insert_spaces\": false},\n \"lsp\": {\"rust\": {\"command\": \"/bin/sh\"}}\n}";
        let removed = layer_file_set(Some(text), "editor.tab_size", None).unwrap();
        let value: serde_json::Value = serde_json::from_str(&removed).unwrap();
        assert_eq!(value["editor"]["tab_size"], serde_json::Value::Null);
        assert_eq!(value["editor"]["insert_spaces"], false);
        let set = layer_file_set(Some(&removed), "editor.tab_size", Some("2")).unwrap();
        let value: serde_json::Value = serde_json::from_str(&set).unwrap();
        assert_eq!(value["editor"]["tab_size"], 2);
        let cleared = layer_file_set(Some(&set), "lsp.rust.command", None).unwrap();
        let value: serde_json::Value = serde_json::from_str(&cleared).unwrap();
        assert!(value.get("lsp").is_none(), "empty parent pruned: {cleared}");
    }
}
