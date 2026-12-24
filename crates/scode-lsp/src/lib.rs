#![forbid(unsafe_code)]
#![deny(missing_docs)]
// Brief rule: no unwrap/expect/assert/panic spellings outside
// #[cfg(test)] in production code, so fallbacks are written as
// match/map_or forms; allow the three clippy idiom lints that
// would rewrite them back to unwrap_or spellings.
#![allow(clippy::manual_unwrap_or)]
#![allow(clippy::manual_unwrap_or_default)]
#![allow(clippy::unnecessary_map_or)]

//! LSP client for scode: capped stdio transport, per-server
//! supervisor with restart backoff, document sync, routing with
//! newest-wins coalescing and circuit breakers, typed P0 feature
//! wrappers, and workspace-edit planning (060-lsp, ADR-0004).
//!
//! Framework decision: the in-house MainLoop + ReqQueue in
//! transport.rs/server.rs is load-bearing. async-lsp 0.2.4's
//! published source fails three ADR-0004 gates by inspection
//! (unchecked Content-Length allocation, unbounded internal
//! channel, first malformed frame exits the loop, outgoing
//! $/cancelRequest unsupported); see research/notes/W5-lsp.md.
//! The async-lsp dependency was removed once the fallback became
//! load-bearing (ADR-0004 names it as the framework only while its
//! gates hold); proposed ADR-0004 amendment text is in
//! research/notes/W8-fix-lsp.md ("For the owner" section).

/// Client facade: start/shutdown/status and typed P0 features.
pub mod client;
/// Typed conversions, Apply guard, workspace-edit planning.
pub mod features;
/// Mock LSP server harness for tests (feature `mock-server`).
#[cfg(feature = "mock-server")]
pub mod mock_server;
/// UTF-16/UTF-8 position conversion at the LSP boundary.
pub mod positions;
/// Language routing: recipes, breakers, coalescing, handles.
pub mod router;
/// Per-server supervisor and in-house MainLoop tasks.
pub mod server;
/// Document synchronization (didOpen/didChange/didClose).
pub mod sync;
/// Capped framing transport and the bounded ReqQueue.
pub mod transport;

/// Wire types of the LSP specification, re-exported for callers
/// that feed server payloads to this crate's converters.
pub use lsp_types;

pub use client::{Client, ClientConfig, FeatureTimeouts, RESTRICTED_MODE_STATUS, WorkspaceTrust};
pub use features::{
    ApplyPlan, CodeActionOut, CommandOut, CompletionItemOut, CompletionOut, DiagnosticOut, FileOps,
    HoverOut, IncomingEditOp, IncomingTextEdit, LocationOut, MemoryFileOps, PathPolicy, PlannedOp,
    PrepareRenameOut, ResponseMeta, apply_response, execute_plan, execute_plan_with_policy,
    plan_workspace_edit,
};
pub use positions::PositionEncoding;
pub use router::{CircuitBreaker, Pending, Recipe, RecipeStatus, Recipes, RequestHandle, Router};
pub use server::{
    CapabilityCache, DiagnosticsStore, ServerState, ServerStatus, ServerSupervisor,
    SupervisorConfig, backoff_for, filtered_env,
};
pub use sync::{DocumentSync, MAX_CHANGES_PER_NOTIFICATION, SyncConfig, SyncKind};
pub use transport::{CappedLspReader, MAX_FRAME_BYTES, TransportError};
