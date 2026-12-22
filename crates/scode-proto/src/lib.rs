#![forbid(unsafe_code)]
#![deny(missing_docs)]

//! Core protocol types for scode: identifiers, revisions, text
//! coordinates (bytes / UTF-16 / line-column), edits and deltas,
//! stable error codes, and the layered configuration schema.
//!
//! This crate is a leaf (`docs/project-structure.md` §2–§3): it
//! depends only on `serde`, `smallvec` and `thiserror`. No `nsh`,
//! `tokio`, `tree-sitter`, or `serde_json` types appear in its
//! public API or its normal dependencies.

/// Configuration schema and layered-merge patches.
pub mod config;
/// The shared-document abstraction: batches, snapshots, source/sink.
pub mod document;
/// Text edits and document deltas.
pub mod edit;
/// Stable error codes and the core error type.
pub mod error;
/// Document, revision and request identifiers.
pub mod id;
/// Text coordinates: byte/UTF-16 offsets, ranges and lines.
pub mod position;
/// Named worker-thread spawn record (test observability).
pub mod thread_names;

pub use config::{
    DocumentConfig, DocumentConfigPatch, EditorConfig, EditorConfigPatch, WorkspaceConfig,
    WorkspaceConfigPatch,
};
pub use document::{
    ByteChange, DocumentSink, DocumentSource, EditBatch, Subscription, TextSnapshot,
    TextSnapshotBackend,
};
pub use edit::{
    ByteEdit, ByteEditList, ChangeOrigin, DocDelta, EditList, TextEdit, coalesce_edits,
};
pub use error::{ErrorCode, ScodeError, ScodeResult};
pub use id::{DocId, RequestId, Revision};
pub use position::{
    ByteOffset, ByteRange, EolKind, LineCol, LineColByte, LineColRange, Utf16Offset, Utf16Range,
};
