//! Public plain-data types of the application core: handles,
//! policies, events, reports and find queries. Everything here is
//! `Send` plain data (no lifetimes into the app, no `nsh` types),
//! per `docs/prd/030-architecture.md` sections 2/6 and W13 brief.

use scode_lsp::features::{
    CodeActionOut, CommandOut, CompletionItemOut, DiagnosticOut, HoverOut, LocationOut,
};
use scode_lsp::server::ServerStatus;
use scode_proto::{
    ByteRange, DocId, LineColRange, RequestId, Revision, ScodeError, ScodeResult, TextEdit,
    Utf16Range,
};
use scode_workspace::{ConflictView, Encoding, Eol};
use std::collections::{HashMap, VecDeque};
use std::path::PathBuf;
use std::sync::mpsc::Receiver;
use std::sync::{Arc, Mutex as StdMutex};
use std::time::Duration;

/// Opaque handle to an open project. Invalid after close/delete
/// (uses then fail with `E_NOT_FOUND`).
#[derive(Copy, Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ProjectHandle(pub u64);

impl ProjectHandle {
    /// Wraps a raw handle number.
    #[must_use]
    pub const fn new(value: u64) -> Self {
        Self(value)
    }
    /// The raw handle number.
    #[must_use]
    pub const fn as_u64(self) -> u64 {
        self.0
    }
}

/// Opaque handle to an open document. A reload mints a new handle;
/// the old one becomes invalid (`E_NOT_FOUND`).
#[derive(Copy, Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct DocHandle(pub u64);

impl DocHandle {
    /// Wraps a raw handle number.
    #[must_use]
    pub const fn new(value: u64) -> Self {
        Self(value)
    }
    /// The raw handle number.
    #[must_use]
    pub const fn as_u64(self) -> u64 {
        self.0
    }
}

/// Trust decision supplied at `open_project` (090 section 11).
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub enum TrustDecision {
    /// Trust this project (persisted) and allow LSP spawn etc.
    Trusted,
    /// Explicitly untrusted: no LSP spawn, no auto-save outside.
    Untrusted,
    /// Use the stored decision (untrusted when none is stored).
    #[default]
    UseStored,
}

/// How close/delete operations treat dirty documents.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub enum DirtyPolicy {
    /// Refuse: report the dirty list and change nothing.
    #[default]
    Prompt,
    /// Save dirty documents first, then proceed.
    SaveAll,
    /// Discard unsaved changes and proceed.
    Discard,
}

/// Origin of a programmatic edit batch (see `apply_edits`).
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum EditOrigin {
    /// Generic programmatic edit (extension / bridge).
    Programmatic,
    /// Find-and-replace in a document.
    Replace,
    /// Document formatting.
    Format,
    /// Symbol rename.
    Rename,
    /// An edit supplied by a language server.
    Lsp,
}

/// How a visible save conflict is resolved (090 section 6).
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum ConflictResolution {
    /// Keep the buffer; consent to overwrite on the next save.
    KeepMine,
    /// Discard the buffer and reload the on-disk text.
    Reload,
}

/// Snapshot of one open document (`App::document`).
#[derive(Clone, Debug, PartialEq)]
pub struct DocumentInfo {
    /// App document handle.
    pub handle: DocHandle,
    /// Mirror document id (shadow / LSP identity).
    pub doc_id: DocId,
    /// Owning project.
    pub project: ProjectHandle,
    /// Current absolute path (updated by renames).
    pub path: PathBuf,
    /// Current mirror revision.
    pub revision: Revision,
    /// Unsaved changes exist.
    pub dirty: bool,
    /// Language-pack name (`rust`, `json`, ...), `None` = plain text.
    pub language: Option<String>,
    /// Encoding detected at open (preserved across saves).
    pub encoding: Encoding,
    /// Dominant EOL style (preserved across saves).
    pub eol: Eol,
    /// Mirror length in UTF-8 bytes.
    pub len_bytes: usize,
    /// Mirror length in UTF-16 code units.
    pub len_utf16: u32,
    /// Disk-conflict banner state (090 section 6).
    pub conflict: ConflictView,
}

/// Outcome of `save_document`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SaveReport {
    /// Path written.
    pub path: PathBuf,
    /// Bytes written.
    pub bytes_written: u64,
    /// FNV hash of the bytes written.
    pub hash: u64,
    /// Mirror revision saved.
    pub revision: Revision,
    /// The save overwrote an external change.
    pub overwrote_external: bool,
    /// That overwrite was consented (`KeepMine`).
    pub consented: bool,
}

/// Outcome of `save_all`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SaveAllReport {
    /// Reports for documents actually written.
    pub saved: Vec<SaveReport>,
    /// Dirty documents whose save failed (path + message).
    pub failed: Vec<(PathBuf, String)>,
}

/// Outcome of `rename_file` and of a symbol `rename_symbol`.
///
/// For a file rename, `from`/`to` are set. For a symbol rename,
/// `files_edited` lists closed files written on disk and
/// `open_edits` the edits applied to open mirrors (also returned
/// for the Editor to apply; the next echo reconciles).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct RenameReport {
    /// File-rename source path, when applicable.
    pub from: Option<PathBuf>,
    /// File-rename target path, when applicable.
    pub to: Option<PathBuf>,
    /// Closed files whose text was written (symbol rename).
    pub files_edited: Vec<PathBuf>,
    /// Edits applied to open documents, per document.
    pub open_edits: Vec<(DocHandle, Vec<TextEdit>)>,
    /// Total number of applied text edits.
    pub edits_applied: usize,
    /// Server operations planned (`willRenameFiles`), if any.
    pub will_rename_ops: usize,
    /// `didRenameFiles` was delivered to a server.
    pub did_rename_notified: bool,
}

/// Outcome of `apply_code_action` (W14 task 1, PRD 060 section 6):
/// a server edit is applied to the mirror and its Editor edits are
/// returned; a command-only action is handed to the bridge, which
/// dispatches it by `CommandOut.command` (commands run only when
/// the server declares them; never through a shell); an action
/// carrying both applies the edit, then hands over the command.
#[derive(Clone, Debug, PartialEq)]
pub enum ApplyCodeAction {
    /// Edits applied to the target document's mirror, for the
    /// Editor to apply (empty for a title-only action). Edits to
    /// other open documents from the same plan are applied to
    /// their mirrors; see the `apply_code_action` docs.
    Edits(Vec<TextEdit>),
    /// Command-only action for the bridge to execute.
    Command(CommandOut),
    /// Both an edit (applied; Editor edits for the target doc)
    /// and a command for the bridge to execute afterwards.
    EditAndCommand {
        /// Edits applied to the target document.
        edits: Vec<TextEdit>,
        /// Command to execute after the edits.
        command: CommandOut,
    },
}
/// Outcome of `close_project`. With `DirtyPolicy::Prompt` and
/// dirty documents present, `closed` is `false`, nothing was
/// closed, and `dirty_blocked` lists the blockers.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CloseReport {
    /// Project root that was (to be) closed.
    pub root: PathBuf,
    /// Whether the project was actually closed.
    pub closed: bool,
    /// Documents closed (paths).
    pub closed_docs: Vec<PathBuf>,
    /// Documents saved by the close (`SaveAll`).
    pub saved: Vec<PathBuf>,
    /// Documents discarded dirty (`Discard`).
    pub discarded: Vec<PathBuf>,
    /// Dirty documents blocking a `Prompt` close.
    pub dirty_blocked: Vec<PathBuf>,
}

/// Case mode for `FindQuery`.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub enum FindCase {
    /// Smart case (insensitive iff the pattern has no uppercase;
    /// for regex this approximates the AST rule in scode-search).
    #[default]
    Smart,
    /// Always case-sensitive.
    Sensitive,
    /// Always case-insensitive.
    Insensitive,
}

/// Find-in-document query.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FindQuery {
    /// Literal text or regex source.
    pub pattern: String,
    /// Treat `pattern` as a regex.
    pub is_regex: bool,
    /// Case mode.
    pub case: FindCase,
    /// Require word boundaries around the match.
    pub whole_word: bool,
}

impl FindQuery {
    /// A literal query (smart case, no whole-word).
    #[must_use]
    pub fn literal(pattern: impl Into<String>) -> Self {
        Self {
            pattern: pattern.into(),
            is_regex: false,
            case: FindCase::Smart,
            whole_word: false,
        }
    }
    /// A regex query (smart case, no whole-word).
    #[must_use]
    pub fn regex(pattern: impl Into<String>) -> Self {
        Self {
            pattern: pattern.into(),
            is_regex: true,
            case: FindCase::Smart,
            whole_word: false,
        }
    }
}

/// One find match, UTF-16 coordinates, sorted by range start.
/// Result lists are capped at 10 000 matches.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FindMatch {
    /// Absolute UTF-16 range in the document.
    pub range: Utf16Range,
    /// Line/column (UTF-16) range of the match.
    pub line_col: LineColRange,
    /// Matched text.
    pub matched_text: Box<str>,
}

/// Replace scope: one exact occurrence, or every match.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum ReplaceScope {
    /// Replace only the match whose range equals `range`.
    One {
        /// Exact UTF-16 range of the occurrence to replace.
        range: Utf16Range,
    },
    /// Replace every match (up to the 10 000 cap).
    All,
}

/// Typed payload of a completed async request (`AppEvent::Completed`).
#[derive(Clone, Debug, PartialEq)]
pub enum CompletedResult {
    /// Completion items.
    Completion(Vec<CompletionItemOut>),
    /// Hover payload.
    Hover(Option<HoverOut>),
    /// Definition locations.
    Definition(Vec<LocationOut>),
    /// Reference locations.
    References(Vec<LocationOut>),
    /// Applied rename report.
    Rename(RenameReport),
    /// Formatting edits applied to the mirror (for the Editor).
    Format(Vec<TextEdit>),
    /// Code actions offered by the server.
    CodeActions(Vec<CodeActionOut>),
    /// The request failed (revision-stale results surface as
    /// `StaleDropped`, never as this variant).
    Error(ScodeError),
}

/// A completed async request delivered by `poll_events`.
#[derive(Clone, Debug, PartialEq)]
pub struct Completed {
    /// App request id (see `PendingRequest::id`).
    pub request: RequestId,
    /// Document the request was issued for.
    pub doc: DocHandle,
    /// Mirror revision the request was issued at.
    pub rev: Revision,
    /// Typed result.
    pub result: CompletedResult,
}

/// Events delivered by `poll_events` (one coalesced batch per
/// call, never blocking longer than the caller's timeout).
#[derive(Clone, Debug, PartialEq)]
pub enum AppEvent {
    /// The file index produced rows (`complete == false` = the
    /// first partial rows; a second event follows when complete).
    IndexReady {
        /// Project the index belongs to.
        project: ProjectHandle,
        /// Project root.
        root: PathBuf,
        /// Indexed file count at emission.
        files: usize,
        /// Whether the initial scan has finished.
        complete: bool,
        /// Engine backing the index.
        engine: scode_index::EngineId,
    },
    /// Session restore finished for a freshly opened project.
    SessionRestored {
        /// Project just opened.
        project: ProjectHandle,
        /// Project root.
        root: PathBuf,
        /// `true` for a clean load; `false` after corrupt recovery.
        recovered: bool,
        /// Restored open-tab paths, in tab order.
        tabs: Vec<PathBuf>,
        /// Recovery/migration notice, when any.
        notice: Option<String>,
    },
    /// Diagnostics arrived for a document (W14 task 2): emitted
    /// on every accepted publish, including byte-identical
    /// republishes. `changed` says whether the snapshot differs
    /// from the previous one (re-render only then); `generation`
    /// is the store generation the snapshot carries (refresh
    /// decorations on every arrival).
    DiagnosticsUpdated {
        /// Document whose diagnostics arrived.
        doc: DocHandle,
        /// Latest diagnostics snapshot.
        diagnostics: Vec<DiagnosticOut>,
        /// Whether the snapshot differs from the previous one.
        changed: bool,
        /// `DiagnosticsStore` generation for the document's uri.
        generation: u64,
    },
    /// An LSP server's status changed.
    LspStatus {
        /// Owning project.
        project: ProjectHandle,
        /// Full status snapshot for the project client.
        status: Vec<ServerStatus>,
    },
    /// An async feature request completed at the current revision.
    Completed(Completed),
    /// An async result was dropped as stale or cancelled.
    StaleDropped {
        /// Dropped request id.
        request: RequestId,
        /// Document the request targeted.
        doc: DocHandle,
        /// Revision the request was issued at.
        rev: Revision,
        /// Revision the document is at now.
        current_rev: Revision,
    },
    /// A document's disk state conflicts with the buffer.
    Conflict {
        /// Conflicted document.
        doc: DocHandle,
        /// Banner view (changed/deleted on disk).
        view: ConflictView,
    },
    /// A clean document was silently reloaded from disk.
    DocumentReloaded {
        /// Reloaded document.
        doc: DocHandle,
        /// New mirror revision.
        rev: Revision,
    },
    /// A path not open as a document changed on disk.
    FileChanged {
        /// Owning project.
        project: ProjectHandle,
        /// Changed path.
        path: PathBuf,
    },
    /// Watcher/index overflow: the caller should rescan the root.
    RescanNeeded {
        /// Owning project.
        project: ProjectHandle,
        /// Root to rescan.
        root: PathBuf,
    },
    /// A crash backup newer than its document is offered.
    BackupOffered {
        /// Original document path.
        path: PathBuf,
        /// Backup file path.
        backup: PathBuf,
    },
}

/// Pollable handle for an async feature request. The typed result
/// is available via `wait`/`try_result`; `poll_events`
/// independently delivers `AppEvent::Completed` (or
/// `StaleDropped` when the document moved past `rev` or the
/// request was cancelled).
#[derive(Debug)]
pub struct PendingRequest<T> {
    id: RequestId,
    doc: DocHandle,
    rev: Revision,
    rx: Receiver<ScodeResult<T>>,
}

impl<T> PendingRequest<T> {
    pub(crate) fn new(
        id: RequestId,
        doc: DocHandle,
        rev: Revision,
        rx: Receiver<ScodeResult<T>>,
    ) -> Self {
        Self { id, doc, rev, rx }
    }
    /// App request id (pass to `App::cancel`).
    #[must_use]
    pub const fn id(&self) -> RequestId {
        self.id
    }
    /// Document the request was issued for.
    #[must_use]
    pub const fn doc(&self) -> DocHandle {
        self.doc
    }
    /// Mirror revision the request was issued at.
    #[must_use]
    pub const fn revision(&self) -> Revision {
        self.rev
    }
    /// Non-blocking typed result, when the task has finished.
    #[must_use]
    pub fn try_result(&self) -> Option<ScodeResult<T>> {
        match self.rx.try_recv() {
            Ok(v) => Some(v),
            Err(std::sync::mpsc::TryRecvError::Empty) => None,
            Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                Some(Err(ScodeError::internal("pending request task dropped")))
            }
        }
    }
    /// Waits up to `timeout` for the typed result.
    #[must_use]
    pub fn wait(&self, timeout: Duration) -> Option<ScodeResult<T>> {
        self.rx.recv_timeout(timeout).ok()
    }
}

pub(crate) struct RawCompleted {
    pub request: RequestId,
    pub doc: DocHandle,
    pub rev: Revision,
    /// Revision after any self-applied edits (rename/format);
    /// stale checks compare against this, not the issue rev.
    pub effective_rev: Revision,
    pub result: CompletedResult,
}

/// Shared completion hub: raw results from tokio tasks plus
/// per-request cancellation flags. Bounded (oldest dropped past
/// `MAX_QUEUED_COMPLETED`).
pub(crate) struct CompletedHub {
    pub queue: StdMutex<VecDeque<RawCompleted>>,
    pub cancels: StdMutex<HashMap<RequestId, Arc<std::sync::atomic::AtomicBool>>>,
}

pub(crate) const MAX_QUEUED_COMPLETED: usize = 4096;

impl CompletedHub {
    pub(crate) fn new() -> Self {
        Self {
            queue: StdMutex::new(VecDeque::new()),
            cancels: StdMutex::new(HashMap::new()),
        }
    }
    pub(crate) fn push(&self, item: RawCompleted) {
        let mut q = self.queue.lock().unwrap_or_else(|e| e.into_inner());
        while q.len() >= MAX_QUEUED_COMPLETED {
            let _ = q.pop_front();
        }
        q.push_back(item);
    }
    pub(crate) fn flag(&self, req: RequestId) -> Option<Arc<std::sync::atomic::AtomicBool>> {
        self.cancels
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&req)
            .cloned()
    }
    pub(crate) fn is_cancelled(&self, req: RequestId) -> bool {
        self.flag(req)
            .is_some_and(|f| f.load(std::sync::atomic::Ordering::SeqCst))
    }
    pub(crate) fn forget(&self, req: RequestId) {
        let _ = self
            .cancels
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&req);
    }
}

/// Byte range alias used in `highlight` signatures.
pub type HighlightRange = ByteRange;
