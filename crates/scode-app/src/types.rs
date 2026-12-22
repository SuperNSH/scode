//! Public plain-data types of the application core: handles,
//! policies, events, reports and find queries. Everything here is
//! `Send` plain data (no lifetimes into the app, no `nsh` types),
//! per `docs/prd/030-architecture.md` sections 2/6 and W13 brief.

use scode_lsp::features::{
    CodeActionOut, CommandOut, CompletionItemOut, DiagnosticOut, HoverOut, LocationOut,
};
use scode_lsp::server::ServerStatus;
use scode_proto::{
    ByteRange, DocId, LineCol, LineColRange, RequestId, Revision, ScodeError, ScodeResult,
    TextEdit, Utf16Range,
};
use scode_workspace::{ConflictView, Encoding, Eol, SettingOrigin};
use std::collections::{HashMap, VecDeque};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::Receiver;
use std::sync::{Arc, Condvar, Mutex as StdMutex};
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

/// Opaque handle to a streamed workspace search
/// (`App::search_workspace_streamed`). Forgotten when its
/// `done` rows drain through `poll_events`.
#[derive(Copy, Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct SearchHandle(pub u64);

impl SearchHandle {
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

/// Effective per-app settings snapshot (`App::settings`).
/// Plain crossable fields only; the bridge maps 1:1.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Settings {
    /// Editor tab size in spaces (at least 1).
    pub tab_size: u32,
    /// Indent with spaces instead of tabs.
    pub insert_spaces: bool,
    /// EOL for new files: `lf`, `crlf`, `cr`, or `mixed`.
    pub default_eol: String,
    /// Encoding label for new files (`auto`, `utf8`,
    /// `utf8bom`, `utf16le`, `utf16be`, `latin1`).
    pub files_encoding: String,
    /// `files.exclude` globs applied on top of the ignore
    /// rules by workspace search (empty means unset).
    pub files_exclude: Vec<String>,
    /// `search.exclude` globs applied by workspace search.
    pub search_exclude: Vec<String>,
    /// Whether language servers may spawn.
    pub lsp_enabled: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            tab_size: 4,
            insert_spaces: true,
            default_eol: "lf".to_string(),
            files_encoding: "auto".to_string(),
            files_exclude: Vec::new(),
            search_exclude: Vec::new(),
            lsp_enabled: true,
        }
    }
}

/// Patch for `App::update_settings`; `Some` fields replace.
/// A refused patch (`E_PARSE`) applies nothing.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SettingsPatch {
    /// New editor tab size.
    pub tab_size: Option<u32>,
    /// New insert-spaces flag.
    pub insert_spaces: Option<bool>,
    /// New default EOL label.
    pub default_eol: Option<String>,
    /// New files encoding label.
    pub files_encoding: Option<String>,
    /// Replacement `files.exclude` glob list.
    pub files_exclude: Option<Vec<String>>,
    /// Replacement `search.exclude` glob list.
    pub search_exclude: Option<Vec<String>>,
    /// Whether language servers may spawn.
    pub lsp_enabled: Option<bool>,
}

/// One setting diff reported by `AppEvent::SettingsDiff` (W68-07).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SettingDiff {
    /// Dotted setting key.
    pub key: String,
    /// Origin before the change.
    pub before_origin: SettingOrigin,
    /// Origin after the change.
    pub after_origin: SettingOrigin,
    /// Serialized JSON value before, when present.
    pub before_value: Option<String>,
    /// Serialized JSON value after, when present.
    pub after_value: Option<String>,
}

/// Consent-sheet row for a settings-configured server command (W68-05).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LspConsentInfo {
    /// Server/recipe id the command applies to.
    pub server_id: String,
    /// Resolved or configured command shown to the user.
    pub command: String,
    /// Layer that configured the command.
    pub source: SettingOrigin,
}

/// Status of one `<config>/lsp/<id>.json` recipe file (W68-06).
/// Invalid files carry an `E_PARSE` error and never affect the other
/// recipes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RecipeFileStatus {
    /// Recipe file path.
    pub path: PathBuf,
    /// Recipe id (from the file, or its stem when parsing failed).
    pub id: Option<String>,
    /// Whether the file parsed and was applied.
    pub ok: bool,
    /// Parse error when `ok` is false.
    pub error: Option<ScodeError>,
}

/// One language-server recipe row (`App::lsp_recipes`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RecipeInfo {
    /// Language id the recipe serves.
    pub language: String,
    /// Server display name (recipe name).
    pub display_name: String,
    /// Whether the server binary resolves and is enabled.
    pub available: bool,
    /// Platform install command when the recipe declares one.
    pub install_command: Option<String>,
}

/// Prepared rename target (`App::prepare_rename`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PrepareRename {
    /// UTF-16 range of the symbol at the cursor.
    pub range: Utf16Range,
    /// Placeholder name (server-supplied or the word itself).
    pub placeholder: String,
}

/// Options for `App::rename_symbol_with_opts`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RenameOpts {
    /// Preview only: count editable occurrences, apply nothing.
    pub dry_run: bool,
}

/// Outcome of `App::rename_symbol_with_opts`.
#[derive(Clone, Debug, PartialEq)]
pub enum RenameOutcome {
    /// Rename applied; mirror edits are in the report.
    Applied {
        /// Applied rename report.
        report: RenameReport,
    },
    /// Dry run: number of editable text occurrences.
    Preview {
        /// Editable occurrence count.
        count: usize,
    },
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

/// Size policy class of an open document (040 section 7, F-33).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum LargeFileMode {
    /// Within the normal size limits.
    #[default]
    Normal,
    /// Above the large-file threshold; syntax/LSP off by default.
    Large,
    /// Above the read-only threshold; saves refuse unless forced.
    ReadOnly,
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
    /// The open-time decode was lossy (invalid bytes became
    /// U+FFFD); a plain save refuses with `E_ENCODING` until
    /// the caller consents via
    /// `App::save_document_allow_lossy` (W15 M5).
    pub lossy: bool,
    /// A byte-order mark was present at open (preserved).
    pub bom: bool,
    /// The user consented to overwrite an external change /
    /// deleted file (`KeepMine`); the next save is the
    /// consented overwrite (W15 L6).
    pub consented: bool,
    /// Mirror length in UTF-8 bytes.
    pub len_bytes: usize,
    /// Mirror length in UTF-16 code units.
    pub len_utf16: u32,
    /// Disk-conflict banner state (090 section 6).
    pub conflict: ConflictView,
    /// The first 8 KiB contain a NUL byte and no UTF-16 BOM
    /// is present (binary guard, F-34).
    pub binary: bool,
    /// Persisted per-tab UI state (cursor, anchor, scroll,
    /// language override, preview).
    pub tab_state: TabState,
    /// Opened read-only outside every project root (or via
    /// `open_document_read_only`) or above the read-only size
    /// threshold without an explicit override; saves refuse
    /// `E_PERMISSION`.
    pub read_only: bool,
    /// Size policy class for large-file behaviour (F-33).
    pub large_file_mode: LargeFileMode,
    /// The move candidates currently offered for a `DeletedOnDisk`
    /// document whose file vanished without an explicit rename (W71);
    /// empty when nothing is offered or the prompt was dismissed. This is
    /// the synchronous re-read of the last `MoveCandidates` event, for a
    /// UI that needs the prompt state outside the event stream (focus).
    pub move_candidates: Vec<MoveCandidate>,
    /// The path a detached document had before it lost its file (W85);
    /// `Some` for a pathless document (`path` is then empty, `dirty` is
    /// reported whatever the editor's state), `None` for a filed document.
    pub detached_origin: Option<PathBuf>,
}

/// Optional second-pass metadata for one explorer entry.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DirMeta {
    /// Entry length in bytes (0 for directories).
    pub len: u64,
    /// Modification time in epoch milliseconds, when known.
    pub modified_ms: Option<u64>,
}

/// One entry of an explorer directory listing (`App::list_dir`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DirEntry {
    /// Full path of the entry.
    pub path: PathBuf,
    /// Bare entry name (lossy when not valid UTF-8; `path`
    /// always carries the exact OS bytes).
    pub name: String,
    /// Whether the entry is a directory (links not followed).
    pub is_dir: bool,
    /// Entry length in bytes (0 for directories).
    pub len: u64,
    /// Modification time in epoch milliseconds, when known.
    pub modified_ms: Option<u64>,
    /// Metadata when the second pass filled it; `None` on a
    /// streaming first page.
    pub meta: Option<DirMeta>,
}

/// Options for `App::list_dir`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ListOpts {
    /// Include dot-file/dot-directory entries.
    pub show_hidden: bool,
    /// Apply the workspace ignore rules.
    pub use_ignore_rules: bool,
}

impl Default for ListOpts {
    fn default() -> Self {
        Self {
            show_hidden: true,
            use_ignore_rules: true,
        }
    }
}

/// Options for `App::open_document_with`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct OpenOpts {
    /// Open a file the binary guard would otherwise refuse.
    pub allow_binary: bool,
    /// Enable syntax and language servers for a large file.
    pub allow_large_file: bool,
    /// Allow saving a file above the read-only size threshold.
    pub force_writable: bool,
}

/// Per-tab UI state persisted with the session (F-01/F-77).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct TabState {
    /// Cursor position (line, UTF-16 column), when reported.
    pub cursor: Option<LineCol>,
    /// Selection anchor, when reported.
    pub anchor: Option<LineCol>,
    /// First visible line as a fractional scroll offset,
    /// when reported.
    pub scroll_top: Option<f32>,
    /// Language-pack name the user forced for this tab.
    pub language_override: Option<String>,
    /// Whether this is a preview tab.
    pub preview: bool,
}

/// One recent-workspace record (F-79).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RecentProject {
    /// Canonical workspace root.
    pub root: PathBuf,
    /// Last-opened time in epoch milliseconds, when known.
    pub last_opened_ms: Option<u64>,
}

/// Outcome of `App::shutdown` (030 section 7).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ShutdownReport {
    /// Servers that shut down gracefully within the timeout.
    pub servers_stopped: usize,
    /// Servers not stopped within the timeout (killed on drop
    /// of the runtime).
    pub killed: usize,
    /// Elapsed wall time in milliseconds.
    pub elapsed_ms: u64,
}

/// Trust state of a path from the trust store (090 section 11).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TrustState {
    /// No decision applies; the UI must prompt. Never treated
    /// as trusted.
    Undecided,
    /// Trusted by the decision at `parent` (the longest-prefix
    /// granting decision at or above the queried root).
    Trusted {
        /// Canonical path carrying the granting decision.
        parent: PathBuf,
    },
    /// An untrusted decision is the longest-prefix winner.
    Untrusted,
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
    /// Completion items plus the server list flag.
    Completion {
        /// Completion items.
        items: Vec<CompletionItemOut>,
        /// `isIncomplete`: re-request on the next keystroke.
        is_incomplete: bool,
    },
    /// Prepared rename target for the request position.
    PrepareRename(PrepareRename),
    /// Dry-run rename preview: editable occurrence count.
    RenamePreview {
        /// Editable occurrence count.
        count: usize,
    },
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
        /// Persisted per-tab state in the same order as
        /// `tabs` (empty when the session carried none).
        tab_states: Vec<TabState>,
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
    /// Completed results were evicted past the hub's dropped
    /// queue bound itself (W16-L5): `dropped` counts results
    /// lost beyond per-item `StaleDropped` surfacing.
    CompletedOverflow {
        /// Number of completed results lost past the
        /// dropped-queue bound since the previous drain.
        dropped: u64,
    },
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
    /// Settings changed via `update_settings`, `reset_setting`, or
    /// the settings watcher (live apply).
    SettingsChanged {
        /// New effective settings snapshot.
        settings: Settings,
    },
    /// Per-key origins/values changed (W68-07, reset/update/watcher).
    SettingsDiff {
        /// Changed keys.
        diffs: Vec<SettingDiff>,
    },
    /// A trusted workspace layer configured an LSP server command
    /// (W68-05): the consent sheet must show it before spawn.
    LspConsent {
        /// Owning project.
        project: ProjectHandle,
        /// Server/recipe id.
        server_id: String,
        /// Command that will be executed (never through a shell).
        command: String,
        /// Layer that configured the command (`Workspace` for
        /// workspace settings).
        source: SettingOrigin,
    },
    /// A user recipe file failed to parse (E_PARSE status).
    RecipeError {
        /// Recipe file path.
        path: PathBuf,
        /// `E_PARSE` error with detail.
        error: ScodeError,
    },
    /// Streamed workspace-search rows for one handle.
    SearchRows {
        /// Stream the rows belong to.
        handle: SearchHandle,
        /// Matches in batch emission order.
        rows: Vec<scode_search::FileMatch>,
        /// Whether the stream finished after these rows.
        done: bool,
    },
    /// A crash backup newer than its document is offered.
    BackupOffered {
        /// Original document path.
        path: PathBuf,
        /// Backup file path.
        backup: PathBuf,
    },
    /// A document opened in a large-file mode (warning once).
    LargeFileMode {
        /// Document opened.
        doc: DocHandle,
        /// Size policy class.
        mode: LargeFileMode,
        /// Syntax highlighting is disabled.
        syntax_disabled: bool,
        /// Language servers are disabled.
        lsp_disabled: bool,
    },
    /// A document's file vanished without an explicit rename naming it
    /// (W71): the bounded scan under the project root found these paths
    /// carrying the document's last known disk content. Emitted once per
    /// removal (an empty list is a plain deletion) and again by
    /// `reconcile_moves` when the list changes; the UI offers Follow
    /// (`App::follow_move`), Keep (`App::dismiss_move_candidates`) or
    /// Save As. Never followed automatically.
    MoveCandidates {
        /// Document that is `DeletedOnDisk`.
        doc: DocHandle,
        /// Candidate destinations, same directory first, possibly empty.
        candidates: Vec<MoveCandidate>,
    },
    /// A document was closed as a side effect of another call (W79:
    /// `App::follow_move` onto the path of a clean document closes it
    /// first); the UI drops its tab for `doc`, whose handle is no longer
    /// valid. Closures the caller asked for (`App::close_document`,
    /// `delete_file`, `close_project`) are not reported.
    DocumentClosed {
        /// Project the document belonged to.
        project: ProjectHandle,
        /// Closed document.
        doc: DocHandle,
        /// Path the document had.
        path: PathBuf,
    },
    /// A document lost its file to another document of the project (W85):
    /// two open documents of one project never share a path, so the loser of
    /// a watcher batch's collision release whose own origin is occupied keeps
    /// its text as a pathless document (`DocumentInfo.path` is empty,
    /// `detached_origin` names `origin`, it reports `dirty`). Emitted once.
    /// Nothing observes, carries, heals or re-offers it; a save refuses
    /// `E_CONFLICT` until `App::save_as` gives it a path; closing it under
    /// `DirtyPolicy::Prompt` refuses like any dirty document.
    DocumentDetached {
        /// Project the document belongs to.
        project: ProjectHandle,
        /// Detached document (handle unchanged).
        doc: DocHandle,
        /// Path the document had.
        origin: PathBuf,
    },
}

/// One possible destination of a document whose file disappeared from
/// disk (W71): a path carrying the document's last known disk content.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MoveCandidate {
    /// Candidate path (under the project root, never backup-shaped
    /// relative to the document; possibly another open document's path,
    /// which `App::follow_move` closes when it is clean and refuses
    /// when it is dirty).
    pub path: PathBuf,
    /// Whether the candidate lives in the document's last directory.
    pub is_dir_parent_same: bool,
}

/// Pollable handle for an async feature request. The typed result
/// is available via `wait`/`try_result`; `poll_events`
/// independently delivers `AppEvent::Completed` (or
/// `StaleDropped` when the document moved past `rev` or the
/// request was cancelled).
pub struct PendingRequest<T> {
    id: RequestId,
    doc: DocHandle,
    rev: Revision,
    rx: StdMutex<Option<Receiver<ScodeResult<T>>>>,
    /// W15 M1: the first observed result, cached so repeat
    /// `try_result`/`wait` calls return it instead of consuming
    /// a one-shot mpsc (pre-fix a second poll yielded `None` or
    /// a bogus disconnected Err). Requires `T: Clone` (all
    /// feature result types are).
    cached: StdMutex<Option<ScodeResult<T>>>,
    /// Hub to forget the cancel flag once the result has been
    /// consumed through this handle (W15 L5: wait-only callers
    /// must not leak cancel entries until `poll_events` drains).
    hub: Option<Arc<CompletedHub>>,
}

impl<T> std::fmt::Debug for PendingRequest<T> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PendingRequest")
            .field("id", &self.id)
            .field("doc", &self.doc)
            .field("rev", &self.rev)
            .finish_non_exhaustive()
    }
}

impl<T> PendingRequest<T> {
    pub(crate) fn with_hub(
        id: RequestId,
        doc: DocHandle,
        rev: Revision,
        rx: Receiver<ScodeResult<T>>,
        hub: Option<Arc<CompletedHub>>,
    ) -> Self {
        Self {
            id,
            doc,
            rev,
            rx: StdMutex::new(Some(rx)),
            cached: StdMutex::new(None),
            hub,
        }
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
}

impl<T: Clone> PendingRequest<T> {
    fn cached_result(&self) -> Option<ScodeResult<T>> {
        self.cached
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    fn store_result(&self, value: ScodeResult<T>) -> ScodeResult<T> {
        let stored = value.clone();
        *self.cached.lock().unwrap_or_else(|e| e.into_inner()) = Some(stored);
        if let Some(hub) = &self.hub {
            hub.forget(self.id);
        }
        value
    }

    /// Non-blocking typed result, when the task has finished.
    /// Repeatable: once observed, the cached result is returned
    /// by every later `try_result`/`wait` call.
    #[must_use]
    pub fn try_result(&self) -> Option<ScodeResult<T>> {
        if let Some(c) = self.cached_result() {
            return Some(c);
        }
        let guard = self.rx.lock().unwrap_or_else(|e| e.into_inner());
        let rx = guard.as_ref()?;
        match rx.try_recv() {
            Ok(v) => Some(self.store_result(v)),
            Err(std::sync::mpsc::TryRecvError::Empty) => None,
            Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                Some(self.store_result(Err(ScodeError::internal("pending request task dropped"))))
            }
        }
    }

    /// Waits up to `timeout` for the typed result. Repeatable
    /// (see `try_result`): a cached result returns immediately.
    #[must_use]
    pub fn wait(&self, timeout: Duration) -> Option<ScodeResult<T>> {
        if let Some(c) = self.cached_result() {
            return Some(c);
        }
        let guard = self.rx.lock().unwrap_or_else(|e| e.into_inner());
        let rx = guard.as_ref()?;
        match rx.recv_timeout(timeout) {
            Ok(v) => Some(self.store_result(v)),
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => None,
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {
                Some(self.store_result(Err(ScodeError::internal("pending request task dropped"))))
            }
        }
    }
}

pub(crate) struct RawCompleted {
    pub request: RequestId,
    pub doc: DocHandle,
    pub rev: Revision,
    /// Revision after any self-applied edits (rename/format);
    /// stale checks compare against this, not the issue rev.
    pub effective_rev: Revision,
    /// W18-L2: cancellation stamped at push time. Poll uses
    /// this stamp, never the live hub flag (the wait path
    /// forgets the flag on consumption, which made poll
    /// classification depend on consumption order).
    pub cancelled: bool,
    /// W18-L3: the request's own mutation landed (rename /
    /// format applied). Poll delivers `Completed` for applied
    /// items regardless of later user edits, matching the
    /// wait path's Ok.
    pub applied: bool,
    pub result: CompletedResult,
}

/// Shared completion hub: raw results from tokio tasks plus
/// per-request cancellation flags. Bounded (oldest dropped past
/// `MAX_QUEUED_COMPLETED`).
pub(crate) struct CompletedHub {
    pub queue: StdMutex<VecDeque<RawCompleted>>,
    /// W15 L5: items evicted by the bound, drained by
    /// `poll_events` as `StaleDropped` instead of vanishing
    /// silently (pre-fix overflow was silent loss).
    pub dropped: StdMutex<VecDeque<RawCompleted>>,
    /// W16-L5: items evicted from the dropped queue itself
    /// (past its own bound), counted and surfaced on drain as
    /// `AppEvent::CompletedOverflow` instead of vanishing.
    pub dropped_overflow: StdMutex<u64>,
    /// Cancel flags keyed by request, tagged with the owning
    /// doc so trust revocation can cancel a project's
    /// in-flight requests (W15 H1).
    pub cancels: StdMutex<HashMap<RequestId, (Arc<CancelSignal>, DocHandle)>>,
    pub poll_notify: PollNotify,
    poll_iterations: AtomicU64,
}

pub(crate) struct PollNotify {
    generation: StdMutex<u64>,
    condvar: Condvar,
}

impl PollNotify {
    pub(crate) fn new() -> Self {
        Self {
            generation: StdMutex::new(0),
            condvar: Condvar::new(),
        }
    }
    pub(crate) fn generation(&self) -> u64 {
        *self.generation.lock().unwrap_or_else(|e| e.into_inner())
    }
    pub(crate) fn notify(&self) {
        {
            let mut guard = self.generation.lock().unwrap_or_else(|e| e.into_inner());
            *guard = guard.wrapping_add(1);
        }
        self.condvar.notify_all();
    }
    pub(crate) fn wait_for_change(&self, generation: u64, timeout: Duration) {
        let guard = self.generation.lock().unwrap_or_else(|e| e.into_inner());
        if *guard == generation {
            let _ = self.condvar.wait_timeout(guard, timeout);
        }
    }
}

pub(crate) struct CancelSignal {
    set: AtomicBool,
    notify: tokio::sync::Notify,
}

impl CancelSignal {
    pub(crate) fn new() -> Self {
        Self {
            set: AtomicBool::new(false),
            notify: tokio::sync::Notify::new(),
        }
    }

    pub(crate) fn set(&self) {
        self.set.store(true, Ordering::SeqCst);
        self.notify.notify_waiters();
    }

    pub(crate) fn is_set(&self) -> bool {
        self.set.load(Ordering::SeqCst)
    }

    pub(crate) async fn wait(&self) {
        loop {
            if self.is_set() {
                return;
            }
            let notified = self.notify.notified();
            tokio::pin!(notified);
            if notified.as_mut().enable() {
                continue;
            }
            if self.is_set() {
                return;
            }
            notified.await;
        }
    }
}

pub(crate) const MAX_QUEUED_COMPLETED: usize = 4096;

impl CompletedHub {
    pub(crate) fn new() -> Self {
        Self {
            queue: StdMutex::new(VecDeque::new()),
            dropped: StdMutex::new(VecDeque::new()),
            dropped_overflow: StdMutex::new(0),
            cancels: StdMutex::new(HashMap::new()),
            poll_notify: PollNotify::new(),
            poll_iterations: AtomicU64::new(0),
        }
    }
    pub(crate) fn push(&self, item: RawCompleted) {
        let mut q = self.queue.lock().unwrap_or_else(|e| e.into_inner());
        while q.len() >= MAX_QUEUED_COMPLETED {
            if let Some(old) = q.pop_front() {
                let mut d = self.dropped.lock().unwrap_or_else(|e| e.into_inner());
                while d.len() >= MAX_QUEUED_COMPLETED {
                    if d.pop_front().is_some() {
                        let mut overflow = self
                            .dropped_overflow
                            .lock()
                            .unwrap_or_else(|e| e.into_inner());
                        *overflow = overflow.saturating_add(1);
                    }
                }
                d.push_back(old);
            }
        }
        q.push_back(item);
        drop(q);
        self.poll_notify.notify();
    }
    pub(crate) fn poll_generation(&self) -> u64 {
        self.poll_notify.generation()
    }
    pub(crate) fn notify_poll(&self) {
        self.poll_notify.notify();
    }
    pub(crate) fn wait_poll_change(&self, generation: u64, timeout: Duration) {
        self.poll_notify.wait_for_change(generation, timeout);
    }
    pub(crate) fn note_poll_iteration(&self) {
        self.poll_iterations.fetch_add(1, Ordering::Relaxed);
    }
    #[cfg(test)]
    pub(crate) fn poll_iterations(&self) -> u64 {
        self.poll_iterations.load(Ordering::Relaxed)
    }
    /// Drains evicted items plus the count lost past the
    /// dropped queue's own bound (W16-L5), resetting both.
    pub(crate) fn drain_dropped_with_overflow(&self) -> (Vec<RawCompleted>, u64) {
        let items: Vec<RawCompleted> = self
            .dropped
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .drain(..)
            .collect();
        let overflow = std::mem::take(
            &mut *self
                .dropped_overflow
                .lock()
                .unwrap_or_else(|e| e.into_inner()),
        );
        (items, overflow)
    }
    pub(crate) fn register_cancel(&self, req: RequestId, doc: DocHandle, flag: Arc<CancelSignal>) {
        self.cancels
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(req, (flag, doc));
    }
    /// Sets the cancel flag on every registered request whose
    /// doc is in `docs` (W15 H1 trust revocation).
    pub(crate) fn cancel_for_docs(&self, docs: &[DocHandle]) {
        let guard = self.cancels.lock().unwrap_or_else(|e| e.into_inner());
        for (flag, doc) in guard.values() {
            if docs.contains(doc) {
                flag.set();
            }
        }
    }
    pub(crate) fn flag(&self, req: RequestId) -> Option<Arc<CancelSignal>> {
        self.cancels
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&req)
            .map(|(f, _)| f.clone())
    }
    pub(crate) fn is_cancelled(&self, req: RequestId) -> bool {
        self.flag(req).is_some_and(|f| f.is_set())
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

#[cfg(test)]
mod w15_hub_tests {
    use super::*;

    /// W15 L5 regression (red on pre-fix code — no `dropped`
    /// queue existed): overflowing the hub must surface the
    /// evicted item for a StaleDropped event, not lose it.
    #[test]
    fn w15_l5_hub_overflow_surfaces_dropped() {
        let hub = CompletedHub::new();
        let item = |n: u64| RawCompleted {
            request: RequestId::new(n),
            doc: DocHandle::new(1),
            rev: Revision::ZERO,
            effective_rev: Revision::ZERO,
            cancelled: false,
            applied: false,
            result: CompletedResult::Error(ScodeError::cancelled()),
        };
        for n in 1..=(MAX_QUEUED_COMPLETED as u64 + 1) {
            hub.push(item(n));
        }
        let (dropped, overflow) = hub.drain_dropped_with_overflow();
        assert_eq!(overflow, 0, "no second-level overflow yet");
        assert_eq!(dropped.len(), 1, "exactly the oldest item must be evicted");
        assert_eq!(dropped[0].request, RequestId::new(1));
        assert_eq!(
            hub.queue.lock().unwrap().len(),
            MAX_QUEUED_COMPLETED,
            "queue stays at the bound"
        );
        let (again, overflow2) = hub.drain_dropped_with_overflow();
        assert!(again.is_empty(), "dropped queue drained");
        assert_eq!(overflow2, 0);
    }

    /// W16-L5 regression: evictions past the dropped queue's own
    /// bound must be counted and surfaced, not silent. Pre-fix
    /// the dropped queue popped silently (no counter existed).
    #[test]
    fn w16_l5_hub_second_level_overflow_counted() {
        let hub = CompletedHub::new();
        let item = |n: u64| RawCompleted {
            request: RequestId::new(n),
            doc: DocHandle::new(1),
            rev: Revision::ZERO,
            effective_rev: Revision::ZERO,
            cancelled: false,
            applied: false,
            result: CompletedResult::Error(ScodeError::cancelled()),
        };
        let total = 2 * MAX_QUEUED_COMPLETED as u64 + 5;
        for n in 1..=total {
            hub.push(item(n));
        }
        let (dropped, overflow) = hub.drain_dropped_with_overflow();
        assert_eq!(
            overflow, 5,
            "items lost past the dropped bound must be counted (W16-L5)"
        );
        assert_eq!(dropped.len(), MAX_QUEUED_COMPLETED);
        assert_eq!(
            dropped[0].request,
            RequestId::new(6),
            "oldest surviving dropped item must be #6 (1..=5 lost)"
        );
        assert_eq!(hub.queue.lock().unwrap().len(), MAX_QUEUED_COMPLETED);
        let (again, overflow2) = hub.drain_dropped_with_overflow();
        assert!(again.is_empty() && overflow2 == 0, "drain resets both");
    }
}
