//! Configuration schema and layered-merge patches (030 §8).
//!
//! Built-in defaults live here; user/workspace settings are applied
//! as [`WorkspaceConfigPatch`] overrides (highest layer wins).
//! Partial JSON deserializes onto the defaults, so a settings file
//! mentioning one key does not reset the rest.

use crate::error::{ErrorCode, ScodeError, ScodeResult};
use crate::position::EolKind;
use serde::{Deserialize, Serialize};

fn default_diff_byte_cap() -> usize {
    DocumentConfig::DEFAULT_DIFF_BYTE_CAP
}
fn default_large_file_bytes() -> usize {
    DocumentConfig::DEFAULT_LARGE_FILE_BYTES
}
fn default_readonly_file_bytes() -> usize {
    DocumentConfig::DEFAULT_READONLY_FILE_BYTES
}
fn default_block_size_bytes() -> usize {
    DocumentConfig::DEFAULT_BLOCK_SIZE_BYTES
}
fn default_delta_history_cap() -> usize {
    DocumentConfig::DEFAULT_DELTA_HISTORY_CAP
}
fn default_tab_size() -> u8 {
    EditorConfig::DEFAULT_TAB_SIZE
}
const fn default_insert_spaces() -> bool {
    true
}
const fn default_soft_wrap() -> bool {
    false
}
fn default_eol() -> EolKind {
    EolKind::Lf
}
fn default_document_config() -> DocumentConfig {
    DocumentConfig::default()
}
fn default_editor_config() -> EditorConfig {
    EditorConfig::default()
}
fn default_schema_version() -> u32 {
    WorkspaceConfig::DEFAULT_SCHEMA_VERSION
}

/// Document-engine limits (diff caps, large-file mode, history).
#[derive(Copy, Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DocumentConfig {
    /// Diff only documents up to this many bytes (030 §4: 256 KiB).
    #[serde(default = "default_diff_byte_cap")]
    pub diff_byte_cap: usize,
    /// Above this size a file is "large" (LSP off by default; 20 MiB).
    #[serde(default = "default_large_file_bytes")]
    pub large_file_bytes: usize,
    /// Above this size a file opens read-only and never gets LSP (100 MiB).
    #[serde(default = "default_readonly_file_bytes")]
    pub readonly_file_bytes: usize,
    /// Rope/block size in bytes (16 KiB).
    #[serde(default = "default_block_size_bytes")]
    pub block_size_bytes: usize,
    /// Maximum retained deltas per document (64).
    #[serde(default = "default_delta_history_cap")]
    pub delta_history_cap: usize,
}

impl DocumentConfig {
    /// Default `diff_byte_cap`: 256 * 1024 bytes.
    pub const DEFAULT_DIFF_BYTE_CAP: usize = 256 * 1024;
    /// Default `large_file_bytes`: 20 * 1024 * 1024 bytes.
    pub const DEFAULT_LARGE_FILE_BYTES: usize = 20 * 1024 * 1024;
    /// Default `readonly_file_bytes`: 100 * 1024 * 1024 bytes.
    pub const DEFAULT_READONLY_FILE_BYTES: usize = 100 * 1024 * 1024;
    /// Default `block_size_bytes`: 16 * 1024 bytes.
    pub const DEFAULT_BLOCK_SIZE_BYTES: usize = 16 * 1024;
    /// Default `delta_history_cap`.
    pub const DEFAULT_DELTA_HISTORY_CAP: usize = 64;

    /// Validates the caps: all must be non-zero and ordered
    /// `diff_byte_cap <= large_file_bytes <= readonly_file_bytes`
    /// (030 §4). Failures are `E_PARSE`.
    pub fn validate(&self) -> ScodeResult<()> {
        let non_zero = [
            ("diff_byte_cap", self.diff_byte_cap),
            ("large_file_bytes", self.large_file_bytes),
            ("readonly_file_bytes", self.readonly_file_bytes),
            ("block_size_bytes", self.block_size_bytes),
            ("delta_history_cap", self.delta_history_cap),
        ];
        for (name, value) in non_zero {
            if value == 0 {
                return Err(ScodeError::new(
                    ErrorCode::Parse,
                    format!("document.{name} must be at least 1"),
                ));
            }
        }
        if self.diff_byte_cap > self.large_file_bytes {
            return Err(ScodeError::new(
                ErrorCode::Parse,
                format!(
                    "document.diff_byte_cap ({}) must be <= large_file_bytes ({})",
                    self.diff_byte_cap, self.large_file_bytes
                ),
            ));
        }
        if self.large_file_bytes > self.readonly_file_bytes {
            return Err(ScodeError::new(
                ErrorCode::Parse,
                format!(
                    "document.large_file_bytes ({}) must be <= readonly_file_bytes ({})",
                    self.large_file_bytes, self.readonly_file_bytes
                ),
            ));
        }
        Ok(())
    }

    /// Applies a layered patch: `Some` fields replace current values.
    #[inline]
    pub fn merge_override(&mut self, patch: &DocumentConfigPatch) {
        if let Some(value) = patch.diff_byte_cap {
            self.diff_byte_cap = value;
        }
        if let Some(value) = patch.large_file_bytes {
            self.large_file_bytes = value;
        }
        if let Some(value) = patch.readonly_file_bytes {
            self.readonly_file_bytes = value;
        }
        if let Some(value) = patch.block_size_bytes {
            self.block_size_bytes = value;
        }
        if let Some(value) = patch.delta_history_cap {
            self.delta_history_cap = value;
        }
    }
}

impl Default for DocumentConfig {
    fn default() -> Self {
        Self {
            diff_byte_cap: Self::DEFAULT_DIFF_BYTE_CAP,
            large_file_bytes: Self::DEFAULT_LARGE_FILE_BYTES,
            readonly_file_bytes: Self::DEFAULT_READONLY_FILE_BYTES,
            block_size_bytes: Self::DEFAULT_BLOCK_SIZE_BYTES,
            delta_history_cap: Self::DEFAULT_DELTA_HISTORY_CAP,
        }
    }
}

/// Editor presentation defaults.
#[derive(Copy, Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct EditorConfig {
    /// Spaces per tab stop (default 4; must be at least 1).
    #[serde(default = "default_tab_size")]
    pub tab_size: u8,
    /// Insert spaces instead of tab characters (default `true`).
    #[serde(default = "default_insert_spaces")]
    pub insert_spaces: bool,
    /// Soft-wrap long lines (default `false`).
    #[serde(default = "default_soft_wrap")]
    pub soft_wrap: bool,
    /// Line ending used for new content (default LF).
    #[serde(default = "default_eol")]
    pub default_eol: EolKind,
}

impl EditorConfig {
    /// Default `tab_size`.
    pub const DEFAULT_TAB_SIZE: u8 = 4;

    /// Validates the editor settings: `tab_size` must be at least 1.
    /// Failures are `E_PARSE`.
    pub fn validate(&self) -> ScodeResult<()> {
        if self.tab_size == 0 {
            return Err(ScodeError::new(
                ErrorCode::Parse,
                "editor.tab_size must be at least 1",
            ));
        }
        Ok(())
    }

    /// Applies a layered patch: `Some` fields replace current values.
    #[inline]
    pub fn merge_override(&mut self, patch: &EditorConfigPatch) {
        if let Some(value) = patch.tab_size {
            self.tab_size = value;
        }
        if let Some(value) = patch.insert_spaces {
            self.insert_spaces = value;
        }
        if let Some(value) = patch.soft_wrap {
            self.soft_wrap = value;
        }
        if let Some(value) = patch.default_eol {
            self.default_eol = value;
        }
    }
}

impl Default for EditorConfig {
    fn default() -> Self {
        Self {
            tab_size: Self::DEFAULT_TAB_SIZE,
            insert_spaces: true,
            soft_wrap: false,
            default_eol: EolKind::Lf,
        }
    }
}

/// Full effective configuration (all layers already merged).
#[derive(Copy, Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkspaceConfig {
    /// Document-engine limits.
    #[serde(default = "default_document_config")]
    pub document: DocumentConfig,
    /// Editor presentation defaults.
    #[serde(default = "default_editor_config")]
    pub editor: EditorConfig,
    /// Schema version of this configuration (default 1).
    #[serde(default = "default_schema_version")]
    pub schema_version: u32,
}

impl WorkspaceConfig {
    /// Default (current) schema version.
    pub const DEFAULT_SCHEMA_VERSION: u32 = 1;

    /// Validates the whole configuration: schema version at least 1
    /// and both sections valid. Failures are `E_PARSE`.
    pub fn validate(&self) -> ScodeResult<()> {
        if self.schema_version == 0 {
            return Err(ScodeError::new(
                ErrorCode::Parse,
                "schema_version must be at least 1",
            ));
        }
        self.document.validate()?;
        self.editor.validate()
    }

    /// Applies one settings layer (030 §8): `Some` patch fields win
    /// over the current values; `None` fields leave them untouched.
    #[inline]
    pub fn merge_override(&mut self, patch: &WorkspaceConfigPatch) {
        if let Some(document) = &patch.document {
            self.document.merge_override(document);
        }
        if let Some(editor) = &patch.editor {
            self.editor.merge_override(editor);
        }
        if let Some(schema_version) = patch.schema_version {
            self.schema_version = schema_version;
        }
    }

    /// Alias for [`merge_override`](Self::merge_override).
    #[inline]
    pub fn apply_patch(&mut self, patch: &WorkspaceConfigPatch) {
        self.merge_override(patch);
    }
}

impl Default for WorkspaceConfig {
    fn default() -> Self {
        Self {
            document: DocumentConfig::default(),
            editor: EditorConfig::default(),
            schema_version: Self::DEFAULT_SCHEMA_VERSION,
        }
    }
}

/// Optional-field patch for [`DocumentConfig`]: `None` means "keep".
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DocumentConfigPatch {
    /// Override for `diff_byte_cap`.
    #[serde(default)]
    pub diff_byte_cap: Option<usize>,
    /// Override for `large_file_bytes`.
    #[serde(default)]
    pub large_file_bytes: Option<usize>,
    /// Override for `readonly_file_bytes`.
    #[serde(default)]
    pub readonly_file_bytes: Option<usize>,
    /// Override for `block_size_bytes`.
    #[serde(default)]
    pub block_size_bytes: Option<usize>,
    /// Override for `delta_history_cap`.
    #[serde(default)]
    pub delta_history_cap: Option<usize>,
}

impl From<DocumentConfig> for DocumentConfigPatch {
    fn from(config: DocumentConfig) -> Self {
        Self {
            diff_byte_cap: Some(config.diff_byte_cap),
            large_file_bytes: Some(config.large_file_bytes),
            readonly_file_bytes: Some(config.readonly_file_bytes),
            block_size_bytes: Some(config.block_size_bytes),
            delta_history_cap: Some(config.delta_history_cap),
        }
    }
}

/// Optional-field patch for [`EditorConfig`]: `None` means "keep".
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct EditorConfigPatch {
    /// Override for `tab_size`.
    #[serde(default)]
    pub tab_size: Option<u8>,
    /// Override for `insert_spaces`.
    #[serde(default)]
    pub insert_spaces: Option<bool>,
    /// Override for `soft_wrap`.
    #[serde(default)]
    pub soft_wrap: Option<bool>,
    /// Override for `default_eol`.
    #[serde(default)]
    pub default_eol: Option<EolKind>,
}

impl From<EditorConfig> for EditorConfigPatch {
    fn from(config: EditorConfig) -> Self {
        Self {
            tab_size: Some(config.tab_size),
            insert_spaces: Some(config.insert_spaces),
            soft_wrap: Some(config.soft_wrap),
            default_eol: Some(config.default_eol),
        }
    }
}

/// One layered-settings override (030 §8): each section is itself an
/// optional-field patch, so a layer may set a single key (for example
/// only `editor.tab_size`) without touching anything else.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkspaceConfigPatch {
    /// Document-section overrides, if this layer touches documents.
    #[serde(default)]
    pub document: Option<DocumentConfigPatch>,
    /// Editor-section overrides, if this layer touches the editor.
    #[serde(default)]
    pub editor: Option<EditorConfigPatch>,
    /// Schema-version override, if this layer sets one.
    #[serde(default)]
    pub schema_version: Option<u32>,
}

impl WorkspaceConfigPatch {
    /// An empty patch (changes nothing).
    #[must_use]
    #[inline]
    pub const fn empty() -> Self {
        Self {
            document: None,
            editor: None,
            schema_version: None,
        }
    }

    /// A patch replacing both sections wholesale (every field `Some`).
    #[must_use]
    pub fn from_sections(document: DocumentConfig, editor: EditorConfig) -> Self {
        Self {
            document: Some(document.into()),
            editor: Some(editor.into()),
            schema_version: None,
        }
    }

    /// Applies this patch to `config`.
    #[inline]
    pub fn apply_to(&self, config: &mut WorkspaceConfig) {
        config.merge_override(self);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn document_defaults_match_brief_and_030() {
        let doc = DocumentConfig::default();
        assert_eq!(doc.diff_byte_cap, 256 * 1024);
        assert_eq!(doc.large_file_bytes, 20 * 1024 * 1024);
        assert_eq!(doc.readonly_file_bytes, 100 * 1024 * 1024);
        assert_eq!(doc.block_size_bytes, 16 * 1024);
        assert_eq!(doc.delta_history_cap, 64);
        assert!(doc.validate().is_ok());
    }

    #[test]
    fn document_validation_rejects_zero_and_disordered_caps() {
        for mutate in [
            (|c: &mut DocumentConfig| c.diff_byte_cap = 0) as fn(&mut DocumentConfig),
            (|c: &mut DocumentConfig| c.large_file_bytes = 0),
            (|c: &mut DocumentConfig| c.readonly_file_bytes = 0),
            (|c: &mut DocumentConfig| c.block_size_bytes = 0),
            (|c: &mut DocumentConfig| c.delta_history_cap = 0),
        ] {
            let mut config = DocumentConfig::default();
            mutate(&mut config);
            assert_eq!(config.validate().unwrap_err().code, ErrorCode::Parse);
        }
        let mut disordered = DocumentConfig::default();
        disordered.diff_byte_cap = disordered.large_file_bytes + 1;
        assert!(disordered.validate().is_err());
        let mut disordered = DocumentConfig::default();
        disordered.large_file_bytes = disordered.readonly_file_bytes + 1;
        assert!(disordered.validate().is_err());
        // Equal boundaries are allowed (ordered with <=).
        let mut equal = DocumentConfig::default();
        equal.diff_byte_cap = equal.large_file_bytes;
        assert!(equal.validate().is_ok());
    }

    #[test]
    fn editor_defaults_and_validation() {
        let editor = EditorConfig::default();
        assert_eq!(editor.tab_size, 4);
        assert!(editor.insert_spaces);
        assert!(!editor.soft_wrap);
        assert_eq!(editor.default_eol, EolKind::Lf);
        assert!(editor.validate().is_ok());
        let bad = EditorConfig {
            tab_size: 0,
            ..editor
        };
        assert_eq!(bad.validate().unwrap_err().code, ErrorCode::Parse);
        assert!(
            EditorConfig {
                tab_size: 1,
                ..editor
            }
            .validate()
            .is_ok()
        );
        assert!(
            EditorConfig {
                tab_size: 255,
                ..editor
            }
            .validate()
            .is_ok()
        );
    }

    #[test]
    fn workspace_defaults_and_validation() {
        let config = WorkspaceConfig::default();
        assert_eq!(config.schema_version, 1);
        assert!(config.validate().is_ok());
        let bad_schema = WorkspaceConfig {
            schema_version: 0,
            ..config
        };
        assert!(bad_schema.validate().is_err());
        let bad_editor = WorkspaceConfig {
            editor: EditorConfig {
                tab_size: 0,
                ..config.editor
            },
            ..config
        };
        assert!(bad_editor.validate().is_err());
        let bad_doc = WorkspaceConfig {
            document: DocumentConfig {
                block_size_bytes: 0,
                ..config.document
            },
            ..config
        };
        assert!(bad_doc.validate().is_err());
    }

    #[test]
    fn merge_override_applies_only_some_fields() {
        let mut config = WorkspaceConfig::default();
        let patch = WorkspaceConfigPatch {
            document: Some(DocumentConfigPatch {
                diff_byte_cap: Some(1024),
                ..DocumentConfigPatch::default()
            }),
            editor: Some(EditorConfigPatch {
                tab_size: Some(2),
                soft_wrap: Some(true),
                ..EditorConfigPatch::default()
            }),
            schema_version: None,
        };
        config.merge_override(&patch);
        assert_eq!(config.document.diff_byte_cap, 1024);
        assert_eq!(config.document.large_file_bytes, 20 * 1024 * 1024); // untouched
        assert_eq!(config.editor.tab_size, 2);
        assert!(config.editor.soft_wrap);
        assert!(config.editor.insert_spaces); // untouched
        assert_eq!(config.schema_version, 1); // untouched
        assert!(config.validate().is_ok());

        // Empty patch is a no-op; later layers win over earlier ones.
        let before = config;
        config.merge_override(&WorkspaceConfigPatch::default());
        assert_eq!(config, before);
        config.apply_patch(&patch); // alias agrees with merge_override
        config.merge_override(&WorkspaceConfigPatch {
            editor: Some(EditorConfigPatch {
                tab_size: Some(8),
                ..EditorConfigPatch::default()
            }),
            ..WorkspaceConfigPatch::default()
        });
        assert_eq!(config.editor.tab_size, 8);
    }

    #[test]
    fn wholesale_patch_from_full_sections() {
        let document = DocumentConfig {
            diff_byte_cap: 42,
            ..DocumentConfig::default()
        };
        let editor = EditorConfig {
            tab_size: 3,
            soft_wrap: true,
            ..EditorConfig::default()
        };
        let patch = WorkspaceConfigPatch::from_sections(document, editor);
        let mut config = WorkspaceConfig::default();
        patch.apply_to(&mut config);
        assert_eq!(config.document, document);
        assert_eq!(config.editor, editor);
        assert_eq!(config.schema_version, 1);
    }

    #[test]
    fn configs_round_trip_and_partial_json_uses_defaults() {
        let config = WorkspaceConfig::default();
        let json = serde_json::to_string(&config).unwrap();
        assert_eq!(
            serde_json::from_str::<WorkspaceConfig>(&json).unwrap(),
            config
        );
        // Partial settings mention one key; the rest stay at defaults.
        let partial: WorkspaceConfig =
            serde_json::from_str(r#"{"editor":{"tab_size":2}}"#).unwrap();
        assert_eq!(partial.editor.tab_size, 2);
        assert!(partial.editor.insert_spaces);
        assert_eq!(partial.document.diff_byte_cap, 256 * 1024);
        assert_eq!(partial.schema_version, 1);
        let empty: WorkspaceConfig = serde_json::from_str("{}").unwrap();
        assert_eq!(empty, config);
        // A patch mentions only the keys it sets.
        let patch: WorkspaceConfigPatch =
            serde_json::from_str(r#"{"editor":{"tab_size":7},"schema_version":2}"#).unwrap();
        assert_eq!(patch.editor.unwrap().tab_size, Some(7));
        assert_eq!(patch.schema_version, Some(2));
        assert_eq!(patch.document, None);
        let round: WorkspaceConfigPatch =
            serde_json::from_str(&serde_json::to_string(&patch).unwrap()).unwrap();
        assert_eq!(round, patch);
    }
}
