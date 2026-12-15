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
//! wrong JSON type keeps its previous (lower-layer/default) value
//! and warns; a layer whose merged result fails validation is
//! reverted wholesale with a warning. JSONC support (line/block
//! comments, trailing commas) is implemented in-crate below.

use crate::fs::FileSystem;
use scode_proto::{ErrorCode, ScodeError, ScodeResult, WorkspaceConfig};
use serde_json::{Map, Value};
use std::collections::BTreeMap;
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

fn parse_eol_name(text: &str) -> Option<scode_proto::EolKind> {
    match text.to_ascii_lowercase().as_str() {
        "lf" => Some(scode_proto::EolKind::Lf),
        "crlf" => Some(scode_proto::EolKind::CrLf),
        "cr" => Some(scode_proto::EolKind::Cr),
        "mixed" => Some(scode_proto::EolKind::Mixed),
        _ => None,
    }
}

/// Applies one known typed field to `config`; `Err` describes the
/// type problem (caller keeps the previous value and warns).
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

/// Raw layer texts for [`SettingsStore::load_from_sources`].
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

/// Effective settings plus preserved unknown keys and warnings.
#[derive(Clone, Debug)]
pub struct SettingsStore {
    config: WorkspaceConfig,
    unknown: BTreeMap<String, Value>,
    warnings: Vec<String>,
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
            config: WorkspaceConfig::default(),
            unknown: BTreeMap::new(),
            warnings: Vec::new(),
        }
    }

    /// Builds settings from raw layer texts (pure; testable).
    /// Parse failures skip that layer with one warning.
    #[must_use]
    pub fn load_from_sources(sources: &SettingsSources) -> Self {
        let mut store = Self::new();
        if let Some(text) = &sources.user {
            store.apply_text_layer("user", text);
        }
        if let Some(text) = &sources.vscode {
            store.apply_text_layer(".vscode", text);
        }
        if let Some(text) = &sources.scode {
            store.apply_text_layer(".scode", text);
        }
        store.apply_env_layer(&sources.env);
        store
    }

    /// Loads layers from disk: `user_path`, then
    /// `<workspace_root>/.vscode/settings.json` and
    /// `<workspace_root>/.scode/settings.json`, then the process
    /// environment. Missing files are skipped; other I/O errors
    /// propagate as `E_IO`-family errors.
    pub fn load(fs: &dyn FileSystem, user_path: &Path, workspace_root: &Path) -> ScodeResult<Self> {
        let mut lossy_warnings: Vec<String> = Vec::new();
        let mut read_layer = |path: &Path, layer: &str| -> ScodeResult<Option<String>> {
            match fs.read(path, 4 * 1024 * 1024) {
                Ok(bytes) => {
                    // L8: never decode lossily in silence.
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
        let user_text = read_layer(user_path, "user")?;
        let vscode_text = read_layer(&workspace_root.join(".vscode/settings.json"), ".vscode")?;
        let scode_text = read_layer(&workspace_root.join(".scode/settings.json"), ".scode")?;
        let env: Vec<(String, String)> = std::env::vars_os()
            .filter_map(|(key, value)| {
                let key = key.to_string_lossy().into_owned();
                if key.starts_with("SCODE__") {
                    Some((key, value.to_string_lossy().into_owned()))
                } else {
                    None
                }
            })
            .collect();
        let mut store = Self::load_from_sources(&SettingsSources {
            user: user_text,
            vscode: vscode_text,
            scode: scode_text,
            env,
        });
        for (i, warning) in lossy_warnings.into_iter().enumerate() {
            store.warnings.insert(i, warning);
        }
        Ok(store)
    }

    /// Replaces everything from `sources` (settings reload path).
    pub fn reload(&mut self, sources: &SettingsSources) {
        *self = Self::load_from_sources(sources);
    }

    /// The effective typed configuration.
    #[must_use]
    pub fn config(&self) -> &WorkspaceConfig {
        &self.config
    }

    /// Load/edit warnings, oldest first.
    #[must_use]
    pub fn warnings(&self) -> &[String] {
        &self.warnings
    }

    /// Preserved unknown keys (top-level names and dotted
    /// `section.field` names), sorted.
    #[must_use]
    pub fn unknown_keys(&self) -> Vec<String> {
        self.unknown.keys().cloned().collect()
    }

    /// Serialized JSON of a preserved unknown key, if present.
    #[must_use]
    pub fn unknown_json(&self, key: &str) -> Option<String> {
        self.unknown.get(key).map(|v| v.to_string())
    }

    /// `files.exclude` strings when set as a preserved key,
    /// otherwise the 090 §16 default list.
    #[must_use]
    pub fn excludes(&self) -> Vec<String> {
        if let Some(Value::Array(items)) = self.unknown.get("files.exclude") {
            return items
                .iter()
                .filter_map(|item| item.as_str().map(|s| s.to_string()))
                .collect();
        }
        // files.exclude may also be preserved as a top-level
        // {"files": {"exclude": [...]}} object.
        if let Some(Value::Object(files)) = self.unknown.get("files")
            && let Some(Value::Array(items)) = files.get("exclude")
        {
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
        self.warnings.push(message);
    }

    fn apply_text_layer(&mut self, layer: &str, text: &str) {
        match parse_jsonc(text) {
            Ok(Value::Object(map)) => self.apply_object_layer(layer, &map),
            Ok(other) => {
                self.warn(format!(
                    "{layer}: settings must be a JSON object, got {other}; layer ignored"
                ));
            }
            Err(error) => {
                self.warn(format!(
                    "{layer}: settings parse error: {error}; layer ignored"
                ));
            }
        }
    }

    fn apply_object_layer(&mut self, layer: &str, map: &Map<String, Value>) {
        let mut candidate = self.config;
        // M5: unknown inserts (and their warnings) are staged and
        // committed only when the typed candidate validates, so a
        // wholesale layer revert cannot leak unknown keys.
        let mut staged_unknown: BTreeMap<String, Value> = BTreeMap::new();
        let mut staged_warnings: Vec<String> = Vec::new();
        for (key, value) in map {
            match key.as_str() {
                "document" | "editor" => {
                    let section = key.as_str();
                    match value.as_object() {
                        Some(section_map) => {
                            for (field, field_value) in section_map {
                                if field_kind(section, field).is_some() {
                                    if let Err(error) =
                                        apply_typed(&mut candidate, section, field, field_value)
                                    {
                                        self.warn(format!(
                                            "{layer}: {section}.{field}: {error}; keeping previous value"
                                        ));
                                    }
                                } else {
                                    let dotted = format!("{section}.{field}");
                                    let is_new = !self.unknown.contains_key(&dotted)
                                        && !staged_unknown.contains_key(&dotted);
                                    staged_unknown.insert(dotted.clone(), field_value.clone());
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
                    if let Err(error) = apply_typed(&mut candidate, "", "schema_version", value) {
                        self.warn(format!(
                            "{layer}: schema_version: {error}; keeping previous value"
                        ));
                    }
                }
                other => {
                    let is_new =
                        !self.unknown.contains_key(other) && !staged_unknown.contains_key(other);
                    staged_unknown.insert(other.to_string(), value.clone());
                    if is_new {
                        staged_warnings.push(format!("{layer}: unknown key {other} preserved"));
                    }
                }
            }
        }
        if self.finish_layer(layer, candidate) {
            for (key, value) in staged_unknown {
                self.unknown.insert(key, value);
            }
            self.warnings.extend(staged_warnings);
        }
    }

    fn apply_env_layer(&mut self, env: &[(String, String)]) {
        let mut candidate = self.config;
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
            if let Err(error) = apply_typed(&mut candidate, &section, &field, &value) {
                self.warn(format!("env {raw_key}: {error}; keeping previous value"));
            }
        }
        self.finish_layer("env", candidate);
    }

    /// Validates the typed candidate; commits it and returns true,
    /// or warns and returns false (layer reverted wholesale).
    fn finish_layer(&mut self, layer: &str, candidate: WorkspaceConfig) -> bool {
        match candidate.validate() {
            Ok(()) => {
                self.config = candidate;
                true
            }
            Err(error) => {
                self.warn(format!(
                    "{layer}: invalid settings ({error}); layer reverted to previous values"
                ));
                false
            }
        }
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
            let mut candidate = self.config;
            apply_typed(&mut candidate, "", "schema_version", &value).map_err(|error| {
                ScodeError::new(ErrorCode::Parse, format!("edit schema_version: {error}"))
            })?;
            candidate.validate()?;
            self.config = candidate;
            return Ok(());
        }
        if let Some((section, field)) = dotted_key.split_once('.')
            && field_kind(section, field).is_some()
        {
            let mut candidate = self.config;
            apply_typed(&mut candidate, section, field, &value).map_err(|error| {
                ScodeError::new(ErrorCode::Parse, format!("edit {dotted_key}: {error}"))
            })?;
            candidate.validate()?;
            self.config = candidate;
            return Ok(());
        }
        let is_new = !self.unknown.contains_key(dotted_key);
        self.unknown.insert(dotted_key.to_string(), value);
        if is_new {
            self.warn(format!("edit: unknown key {dotted_key} preserved"));
        }
        Ok(())
    }

    /// Serializes typed config plus preserved unknown keys back to
    /// a JSON object string (pretty). Unknown dotted keys nest
    /// under their section object.
    pub fn to_json_string(&self) -> ScodeResult<String> {
        let mut root = serde_json::to_value(self.config)
            .map_err(|e| ScodeError::new(ErrorCode::Io, format!("settings serialize: {e}")))?;
        let Some(root_map) = root.as_object_mut() else {
            return Err(ScodeError::internal(
                "settings serialize: root not an object",
            ));
        };
        for (key, value) in &self.unknown {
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
}
