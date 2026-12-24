//! The document snapshot the host pushes and `editor-read` serves from.
//!
//! One snapshot per host process (the visible document). Lines are 0-based and split at `\n`
//! (the newline stays in the line); columns are UTF-8 byte offsets inside the line. A range is
//! half-open: from `(start_line, start_col)` inclusive to `(end_line, end_col)` exclusive.

use std::sync::{Arc, Mutex};

use scode_proto::{ErrorCode, ScodeError, ScodeResult};

/// Maximum snapshot text (`document { text ≤ 1 MiB }`).
pub const MAX_TEXT_BYTES: usize = 1024 * 1024;
/// Maximum document uri.
pub const MAX_URI_BYTES: usize = 4096;
/// Maximum language id.
pub const MAX_LANGUAGE_ID_BYTES: usize = 64;
/// Identity of the snapshot.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DocId {
    /// Document uri.
    pub uri: String,
    /// Language id (`rust`, `markdown`, …).
    #[serde(rename = "language-id")]
    pub language_id: String,
    /// Host revision; bumped on every push.
    pub revision: u64,
}

impl DocId {
    /// Shape check.
    pub fn validate(&self) -> ScodeResult<()> {
        if self.uri.is_empty() || self.uri.len() > MAX_URI_BYTES {
            return Err(ScodeError::new(ErrorCode::Parse, "document uri invalid"));
        }
        if self.language_id.is_empty() || self.language_id.len() > MAX_LANGUAGE_ID_BYTES {
            return Err(ScodeError::new(ErrorCode::Parse, "language id invalid"));
        }
        Ok(())
    }
}

/// One immutable snapshot.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Document {
    /// Identity.
    pub id: DocId,
    /// The workspace that pushed the snapshot (`document { workspaceId }`); `None` = unknown,
    /// which a `workspace:<id>` scope never covers.
    pub workspace_id: Option<String>,
    /// Text (≤ [`MAX_TEXT_BYTES`], valid UTF-8 by construction).
    pub text: Arc<str>,
    line_starts: Vec<usize>,
}

impl Document {
    /// Builds a snapshot of unknown workspace; the text is bounded and the line index is
    /// computed once.
    pub fn new(id: DocId, text: Arc<str>) -> ScodeResult<Document> {
        id.validate()?;
        if text.len() > MAX_TEXT_BYTES {
            return Err(ScodeError::new(
                ErrorCode::Parse,
                format!("document text over {} bytes", MAX_TEXT_BYTES),
            ));
        }
        let mut line_starts = vec![0];
        for (at, byte) in text.bytes().enumerate() {
            if byte == b'\n' && at + 1 < text.len() {
                line_starts.push(at + 1);
            }
        }
        Ok(Document {
            id,
            workspace_id: None,
            text,
            line_starts,
        })
    }

    /// The same snapshot pushed by `workspace_id` (`None` leaves it unknown).
    #[must_use]
    pub fn with_workspace_id(mut self, workspace_id: Option<String>) -> Document {
        self.workspace_id = workspace_id;
        self
    }

    /// Number of lines (at least 1).
    #[must_use]
    pub fn lines(&self) -> usize {
        self.line_starts.len()
    }

    fn offset_of(&self, line: usize, col: usize) -> ScodeResult<usize> {
        let start = *self
            .line_starts
            .get(line)
            .ok_or_else(|| ScodeError::new(ErrorCode::Parse, "range line out of bounds"))?;
        let end = self
            .line_starts
            .get(line + 1)
            .map_or(self.text.len(), |next| next - 1);
        if start + col > end {
            return Err(ScodeError::new(
                ErrorCode::Parse,
                "range column out of bounds",
            ));
        }
        Ok(start + col)
    }

    /// The text of the half-open range; `E_PARSE` when the range is inverted or out of bounds.
    pub fn read_range(
        &self,
        start_line: u32,
        start_col: u32,
        end_line: u32,
        end_col: u32,
    ) -> ScodeResult<String> {
        let start = self.offset_of(start_line as usize, start_col as usize)?;
        let end = self.offset_of(end_line as usize, end_col as usize)?;
        if end < start {
            return Err(ScodeError::new(ErrorCode::Parse, "range end before start"));
        }
        if !self.text.is_char_boundary(start) || !self.text.is_char_boundary(end) {
            return Err(ScodeError::new(
                ErrorCode::Parse,
                "range splits a character",
            ));
        }
        Ok(self.text[start..end].to_owned())
    }
}

/// Shared slot holding the current snapshot; extensions keep a handle, the host replaces it.
pub type DocumentHandle = Arc<Mutex<Option<Arc<Document>>>>;

/// A fresh empty slot.
#[must_use]
pub fn new_handle() -> DocumentHandle {
    Arc::new(Mutex::new(None))
}
