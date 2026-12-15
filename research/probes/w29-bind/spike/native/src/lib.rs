
use nsh_core::prelude::*;
use scode_app::{
    App, AppConfig, AppEvent, ConflictResolution, DirtyPolicy, DocHandle, EditOrigin, FindCase,
    FindQuery, ProjectHandle, ReplaceScope, TrustDecision,
};
use scode_proto::{ByteRange, ErrorCode, LineCol, LineColRange, ScodeError, TextEdit, Utf16Range};
use scode_search::{CancelToken, Case as SearchCase, TextQuery};
use std::path::PathBuf;
use std::sync::Mutex;
use std::time::Duration;

static APP: Mutex<Option<App>> = Mutex::new(None);

fn storage_root() -> PathBuf {
    match std::env::var_os("SCODE_BIND_STORAGE") {
        Some(v) => PathBuf::from(v),
        None => {
            let home = std::env::var_os("HOME").unwrap_or_default();
            PathBuf::from(home).join("cache/w29-bind/storage")
        }
    }
}

fn err_string(e: &ScodeError) -> String {
    match &e.detail {
        Some(d) => format!("{}: {} ({})", e.code.as_str(), e.message, d),
        None => format!("{}: {}", e.code.as_str(), e.message),
    }
}

fn call<T, F: FnOnce(&App) -> Result<T, ScodeError>>(f: F) -> Result<T, String> {
    let mut slot = APP.lock().unwrap_or_else(|e| e.into_inner());
    if slot.is_none() {
        let storage = storage_root();
        let _ = std::fs::create_dir_all(&storage);
        match App::new(AppConfig::with_storage_root(storage)) {
            Ok(a) => *slot = Some(a),
            Err(e) => return Err(err_string(&e)),
        }
    }
    let guard: &App = slot.as_ref().unwrap();
    match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| f(guard))) {
        Ok(Ok(v)) => Ok(v),
        Ok(Err(e)) => Err(err_string(&e)),
        Err(_) => Err("E_INTERNAL: panic in scode-app".to_string()),
    }
}

fn _unused_code(_c: ErrorCode) {}

/// Trust decision at open_project.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, PropEnum)]
pub enum TrustDto {
    /// Trust the project.
    Trusted,
    /// Do not trust the project.
    Untrusted,
    /// Use the stored decision.
    #[default]
    UseStored,
}

impl From<TrustDto> for TrustDecision {
    fn from(v: TrustDto) -> Self {
        match v {
            TrustDto::Trusted => TrustDecision::Trusted,
            TrustDto::Untrusted => TrustDecision::Untrusted,
            TrustDto::UseStored => TrustDecision::UseStored,
        }
    }
}

/// Dirty handling policy.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, PropEnum)]
pub enum DirtyDto {
    /// Refuse when dirty documents exist.
    #[default]
    Prompt,
    /// Save dirty documents first.
    SaveAll,
    /// Discard dirty changes.
    Discard,
}

impl From<DirtyDto> for DirtyPolicy {
    fn from(v: DirtyDto) -> Self {
        match v {
            DirtyDto::Prompt => DirtyPolicy::Prompt,
            DirtyDto::SaveAll => DirtyPolicy::SaveAll,
            DirtyDto::Discard => DirtyPolicy::Discard,
        }
    }
}

/// Origin of a programmatic edit batch.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PropEnum)]
pub enum EditOriginDto {
    /// Generic programmatic edit.
    Programmatic,
    /// Find-and-replace.
    Replace,
    /// Formatting.
    Format,
    /// Symbol rename.
    Rename,
    /// Language-server edit.
    Lsp,
}

impl From<EditOriginDto> for EditOrigin {
    fn from(v: EditOriginDto) -> Self {
        match v {
            EditOriginDto::Programmatic => EditOrigin::Programmatic,
            EditOriginDto::Replace => EditOrigin::Replace,
            EditOriginDto::Format => EditOrigin::Format,
            EditOriginDto::Rename => EditOrigin::Rename,
            EditOriginDto::Lsp => EditOrigin::Lsp,
        }
    }
}

/// Case mode for find queries.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, PropEnum)]
pub enum FindCaseDto {
    /// Smart case.
    #[default]
    Smart,
    /// Case-sensitive.
    Sensitive,
    /// Case-insensitive.
    Insensitive,
}

impl From<FindCaseDto> for FindCase {
    fn from(v: FindCaseDto) -> Self {
        match v {
            FindCaseDto::Smart => FindCase::Smart,
            FindCaseDto::Sensitive => FindCase::Sensitive,
            FindCaseDto::Insensitive => FindCase::Insensitive,
        }
    }
}

/// Workspace-search case mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, PropEnum)]
pub enum SearchCaseDto {
    /// Smart case.
    #[default]
    Smart,
    /// Case-sensitive.
    Sensitive,
    /// Case-insensitive.
    Insensitive,
}

impl From<SearchCaseDto> for SearchCase {
    fn from(v: SearchCaseDto) -> Self {
        match v {
            SearchCaseDto::Smart => SearchCase::Smart,
            SearchCaseDto::Sensitive => SearchCase::Sensitive,
            SearchCaseDto::Insensitive => SearchCase::Insensitive,
        }
    }
}

/// Detected text encoding.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PropEnum)]
pub enum EncodingDto {
    /// Plain UTF-8.
    Utf8,
    /// UTF-8 with BOM.
    Utf8Bom,
    /// UTF-16 little-endian.
    Utf16Le,
    /// UTF-16 big-endian.
    Utf16Be,
    /// Latin-1 fallback.
    Latin1,
    /// Guessed encoding.
    Guessed,
}

impl From<scode_workspace::Encoding> for EncodingDto {
    fn from(v: scode_workspace::Encoding) -> Self {
        match v {
            scode_workspace::Encoding::Utf8 => EncodingDto::Utf8,
            scode_workspace::Encoding::Utf8Bom => EncodingDto::Utf8Bom,
            scode_workspace::Encoding::Utf16Le => EncodingDto::Utf16Le,
            scode_workspace::Encoding::Utf16Be => EncodingDto::Utf16Be,
            scode_workspace::Encoding::Latin1 => EncodingDto::Latin1,
            scode_workspace::Encoding::Guessed => EncodingDto::Guessed,
        }
    }
}

/// Line-ending style.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PropEnum)]
pub enum EolDto {
    /// LF only.
    Lf,
    /// CRLF only.
    Crlf,
    /// CR only.
    Cr,
    /// Mixed endings.
    Mixed,
}

impl From<scode_workspace::Eol> for EolDto {
    fn from(v: scode_workspace::Eol) -> Self {
        match v {
            scode_workspace::Eol::Lf => EolDto::Lf,
            scode_workspace::Eol::Crlf => EolDto::Crlf,
            scode_workspace::Eol::Cr => EolDto::Cr,
            scode_workspace::Eol::Mixed => EolDto::Mixed,
        }
    }
}

/// Disk-conflict banner state.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PropEnum)]
pub enum ConflictDto {
    /// No visible conflict.
    Clean,
    /// Changed on disk while dirty.
    ChangedOnDisk,
    /// Deleted on disk.
    DeletedOnDisk,
}

impl From<scode_workspace::ConflictView> for ConflictDto {
    fn from(v: scode_workspace::ConflictView) -> Self {
        match v {
            scode_workspace::ConflictView::Clean => ConflictDto::Clean,
            scode_workspace::ConflictView::ChangedOnDisk => ConflictDto::ChangedOnDisk,
            scode_workspace::ConflictView::DeletedOnDisk => ConflictDto::DeletedOnDisk,
        }
    }
}

/// Syntax token kind.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PropEnum)]
pub enum TokenKindDto {
    /// Comment.
    Comment,
    /// Keyword.
    Keyword,
    /// String.
    String,
    /// Number.
    Number,
    /// Name.
    Title,
    /// Attribute.
    Attr,
    /// Built-in.
    Built,
    /// Deletion.
    Deletion,
}

impl From<scode_syntax::TokenKind> for TokenKindDto {
    fn from(v: scode_syntax::TokenKind) -> Self {
        match v {
            scode_syntax::TokenKind::Comment => TokenKindDto::Comment,
            scode_syntax::TokenKind::Keyword => TokenKindDto::Keyword,
            scode_syntax::TokenKind::String => TokenKindDto::String,
            scode_syntax::TokenKind::Number => TokenKindDto::Number,
            scode_syntax::TokenKind::Title => TokenKindDto::Title,
            scode_syntax::TokenKind::Attr => TokenKindDto::Attr,
            scode_syntax::TokenKind::Built => TokenKindDto::Built,
            scode_syntax::TokenKind::Deletion => TokenKindDto::Deletion,
        }
    }
}

/// Match source of a quick-open hit.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PropEnum)]
pub enum MatchSourceDto {
    /// Fff engine.
    Fff,
    /// Ignore-walker fallback.
    Ignore,
}

impl From<scode_index::MatchSource> for MatchSourceDto {
    fn from(v: scode_index::MatchSource) -> Self {
        match v {
            scode_index::MatchSource::Fff => MatchSourceDto::Fff,
            scode_index::MatchSource::Ignore => MatchSourceDto::Ignore,
        }
    }
}

/// LSP server lifecycle state.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PropEnum)]
pub enum ServerStateDto {
    /// Not running.
    Stopped,
    /// Process spawned.
    Starting,
    /// Initialize sent.
    Initializing,
    /// Ready for requests.
    Ready,
    /// Running impaired.
    Degraded,
    /// Gave up after failures.
    Failed,
}

impl From<scode_lsp::server::ServerState> for ServerStateDto {
    fn from(v: scode_lsp::server::ServerState) -> Self {
        match v {
            scode_lsp::server::ServerState::Stopped => ServerStateDto::Stopped,
            scode_lsp::server::ServerState::Starting => ServerStateDto::Starting,
            scode_lsp::server::ServerState::Initializing => ServerStateDto::Initializing,
            scode_lsp::server::ServerState::Ready => ServerStateDto::Ready,
            scode_lsp::server::ServerState::Degraded => ServerStateDto::Degraded,
            scode_lsp::server::ServerState::Failed => ServerStateDto::Failed,
        }
    }
}

/// A half-open byte range.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, JsObject)]
pub struct ByteRangeDto {
    /// Start byte offset.
    pub start: u32,
    /// End byte offset.
    pub end: u32,
}

impl From<ByteRangeDto> for ByteRange {
    fn from(v: ByteRangeDto) -> Self { ByteRange { start: v.start, end: v.end } }
}
impl From<ByteRange> for ByteRangeDto {
    fn from(v: ByteRange) -> Self { Self { start: v.start, end: v.end } }
}

/// A half-open UTF-16 range.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, JsObject)]
pub struct Utf16RangeDto {
    /// Start UTF-16 offset.
    pub start: u32,
    /// End UTF-16 offset.
    pub end: u32,
}

impl From<Utf16RangeDto> for Utf16Range {
    fn from(v: Utf16RangeDto) -> Self { Utf16Range { start: v.start, end: v.end } }
}
impl From<Utf16Range> for Utf16RangeDto {
    fn from(v: Utf16Range) -> Self { Self { start: v.start, end: v.end } }
}

/// A UTF-16 line/column position.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, JsObject)]
pub struct LineColDto {
    /// Zero-based line.
    pub line: u32,
    /// Zero-based UTF-16 column.
    pub columnUtf16: u32,
}

impl From<LineColDto> for LineCol {
    fn from(v: LineColDto) -> Self { LineCol { line: v.line, column_utf16: v.columnUtf16 } }
}
impl From<LineCol> for LineColDto {
    fn from(v: LineCol) -> Self { Self { line: v.line, columnUtf16: v.column_utf16 } }
}

/// A line/column range.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, JsObject)]
pub struct LineColRangeDto {
    /// Start position.
    pub start: LineColDto,
    /// End position.
    pub end: LineColDto,
}

impl From<LineColRange> for LineColRangeDto {
    fn from(v: LineColRange) -> Self {
        Self { start: v.start.into(), end: v.end.into() }
    }
}

/// One text edit in UTF-16 coordinates.
#[derive(Debug, Clone, PartialEq, Eq, Default, JsObject)]
pub struct TextEditDto {
    /// Start UTF-16 offset.
    pub startUtf16: u32,
    /// End UTF-16 offset.
    pub endUtf16: u32,
    /// Replacement text.
    pub newText: String,
}

impl From<TextEditDto> for TextEdit {
    fn from(v: TextEditDto) -> Self {
        TextEdit { start_utf16: v.startUtf16, end_utf16: v.endUtf16, new_text: v.newText.into() }
    }
}
impl From<TextEdit> for TextEditDto {
    fn from(v: TextEdit) -> Self {
        Self { startUtf16: v.start_utf16, endUtf16: v.end_utf16, newText: v.new_text.to_string() }
    }
}

/// Snapshot of one open document.
#[derive(Debug, Clone, PartialEq, JsObject)]
pub struct DocumentInfoDto {
    /// App document handle.
    pub handle: u64,
    /// Mirror document id.
    pub docId: u32,
    /// Owning project handle.
    pub project: u64,
    /// Absolute path as text.
    pub path: String,
    /// Current mirror revision.
    pub revision: u64,
    /// Unsaved changes exist.
    pub dirty: bool,
    /// Language-pack name.
    pub language: Option<String>,
    /// Detected encoding.
    pub encoding: EncodingDto,
    /// Dominant EOL style.
    pub eol: EolDto,
    /// Lossy open-time decode.
    pub lossy: bool,
    /// BOM was present.
    pub bom: bool,
    /// Overwrite consented.
    pub consented: bool,
    /// Mirror length in bytes.
    pub lenBytes: u64,
    /// Mirror length in UTF-16 units.
    pub lenUtf16: u32,
    /// Disk-conflict state.
    pub conflict: ConflictDto,
}

impl From<scode_app::DocumentInfo> for DocumentInfoDto {
    fn from(v: scode_app::DocumentInfo) -> Self {
        Self {
            handle: v.handle.as_u64(),
            docId: v.doc_id.as_u32(),
            project: v.project.as_u64(),
            path: v.path.to_string_lossy().into_owned(),
            revision: v.revision.as_u64(),
            dirty: v.dirty,
            language: v.language,
            encoding: v.encoding.into(),
            eol: v.eol.into(),
            lossy: v.lossy,
            bom: v.bom,
            consented: v.consented,
            lenBytes: v.len_bytes as u64,
            lenUtf16: v.len_utf16,
            conflict: v.conflict.into(),
        }
    }
}

/// Outcome of save_document.
#[derive(Debug, Clone, PartialEq, Eq, JsObject)]
pub struct SaveReportDto {
    /// Path written.
    pub path: String,
    /// Bytes written.
    pub bytesWritten: u64,
    /// FNV hash of bytes written.
    pub hash: u64,
    /// Mirror revision saved.
    pub revision: u64,
    /// Overwrote an external change.
    pub overwroteExternal: bool,
    /// Overwrite was consented.
    pub consented: bool,
}

impl From<scode_app::SaveReport> for SaveReportDto {
    fn from(v: scode_app::SaveReport) -> Self {
        Self {
            path: v.path.to_string_lossy().into_owned(),
            bytesWritten: v.bytes_written,
            hash: v.hash,
            revision: v.revision.as_u64(),
            overwroteExternal: v.overwrote_external,
            consented: v.consented,
        }
    }
}

/// Outcome of close_project.
#[derive(Debug, Clone, PartialEq, Eq, JsObject)]
pub struct CloseReportDto {
    /// Project root.
    pub root: String,
    /// Actually closed.
    pub closed: bool,
    /// Closed document paths.
    pub closedDocs: Vec<String>,
    /// Saved document paths.
    pub saved: Vec<String>,
    /// Discarded dirty paths.
    pub discarded: Vec<String>,
    /// Dirty blockers.
    pub dirtyBlocked: Vec<String>,
}

impl From<scode_app::CloseReport> for CloseReportDto {
    fn from(v: scode_app::CloseReport) -> Self {
        let ps = |xs: Vec<PathBuf>| xs.into_iter().map(|p| p.to_string_lossy().into_owned()).collect();
        Self { root: v.root.to_string_lossy().into_owned(), closed: v.closed, closedDocs: ps(v.closed_docs), saved: ps(v.saved), discarded: ps(v.discarded), dirtyBlocked: ps(v.dirty_blocked) }
    }
}

/// Find query.
#[derive(Debug, Clone, PartialEq, Eq, JsObject)]
pub struct FindQueryDto {
    /// Literal text or regex source.
    pub pattern: String,
    /// Treat pattern as regex.
    pub isRegex: bool,
    /// Case mode.
    pub case: FindCaseDto,
    /// Require word boundaries.
    pub wholeWord: bool,
}

impl From<FindQueryDto> for FindQuery {
    fn from(v: FindQueryDto) -> Self {
        FindQuery { pattern: v.pattern, is_regex: v.isRegex, case: v.case.into(), whole_word: v.wholeWord }
    }
}

/// One find match.
#[derive(Debug, Clone, PartialEq, Eq, JsObject)]
pub struct FindMatchDto {
    /// UTF-16 range.
    pub range: Utf16RangeDto,
    /// Line/column range.
    pub lineCol: LineColRangeDto,
    /// Matched text.
    pub matchedText: String,
}

impl From<scode_app::FindMatch> for FindMatchDto {
    fn from(v: scode_app::FindMatch) -> Self {
        Self { range: v.range.into(), lineCol: v.line_col.into(), matchedText: v.matched_text.to_string() }
    }
}

/// Replace scope: one occurrence or all.
#[derive(Debug, Clone, Copy, PartialEq, Eq, JsObject)]
#[prop(tag = "kind")]
pub enum ReplaceScopeDto {
    /// Exactly one occurrence.
    One {
        /// Exact UTF-16 range.
        range: Utf16RangeDto,
    },
    /// Every match.
    All,
}

impl From<ReplaceScopeDto> for ReplaceScope {
    fn from(v: ReplaceScopeDto) -> Self {
        match v {
            ReplaceScopeDto::One { range } => ReplaceScope::One { range: range.into() },
            ReplaceScopeDto::All => ReplaceScope::All,
        }
    }
}

/// Workspace text-search query.
#[derive(Debug, Clone, PartialEq, JsObject)]
pub struct TextQueryDto {
    /// Literal or regex pattern.
    pub pattern: String,
    /// Case mode.
    pub case: SearchCaseDto,
    /// Require word boundaries.
    pub wholeWord: bool,
    /// Pattern is a regex.
    pub isRegex: bool,
    /// Include globs.
    pub include: Vec<String>,
    /// Exclude globs.
    pub exclude: Vec<String>,
    /// Maximum results.
    pub maxResults: u64,
    /// Follow symlinked directories.
    pub followSymlinks: bool,
}

impl From<TextQueryDto> for TextQuery {
    fn from(v: TextQueryDto) -> Self {
        TextQuery {
            pattern: v.pattern,
            case: v.case.into(),
            whole_word: v.wholeWord,
            is_regex: v.isRegex,
            include: v.include,
            exclude: v.exclude,
            max_results: v.maxResults as usize,
            follow_symlinks: v.followSymlinks,
        }
    }
}

/// One workspace-search match line.
#[derive(Debug, Clone, PartialEq, JsObject)]
pub struct FileMatchDto {
    /// File path as text.
    pub path: String,
    /// Zero-based line.
    pub line: u32,
    /// UTF-16 column in line.
    pub columnUtf16: u32,
    /// Absolute UTF-16 range.
    pub range: Utf16RangeDto,
    /// Line text.
    pub lineText: String,
}

impl From<scode_search::FileMatch> for FileMatchDto {
    fn from(v: scode_search::FileMatch) -> Self {
        Self {
            path: v.path.to_string_lossy().into_owned(),
            line: v.line,
            columnUtf16: v.column_utf16,
            range: Utf16RangeDto { start: v.range.start, end: v.range.end },
            lineText: v.line_text.to_string(),
        }
    }
}

/// Workspace-search outcome with report counters.
#[derive(Debug, Clone, PartialEq, JsObject)]
pub struct WorkspaceSearchDto {
    /// Files examined.
    pub files: u64,
    /// Matches delivered.
    pub matches: u64,
    /// Result cap reached.
    pub truncated: bool,
    /// Run was cancelled.
    pub cancelled: bool,
    /// Index enumeration incomplete.
    pub partial: bool,
    /// Binary files skipped.
    pub binarySkipped: u64,
    /// Elapsed milliseconds, truncated.
    pub elapsedMs: u64,
    /// Match rows.
    pub results: Vec<FileMatchDto>,
}

/// One quick-open hit.
#[derive(Debug, Clone, PartialEq, JsObject)]
pub struct PathMatchDto {
    /// Absolute path as text.
    pub path: String,
    /// Engine score.
    pub score: f64,
    /// Frecency/open count.
    pub frecency: u32,
    /// Engine that produced it.
    pub source: MatchSourceDto,
}

impl From<scode_index::PathMatch> for PathMatchDto {
    fn from(v: scode_index::PathMatch) -> Self {
        Self { path: v.path.to_string_lossy().into_owned(), score: v.score as f64, frecency: v.frecency, source: v.source.into() }
    }
}

/// One highlighted token.
#[derive(Debug, Clone, Copy, PartialEq, Eq, JsObject)]
pub struct EditorTokenDto {
    /// Byte range.
    pub range: ByteRangeDto,
    /// Token kind.
    pub kind: TokenKindDto,
}

/// One budgeted highlight batch.
#[derive(Debug, Clone, PartialEq, Eq, JsObject)]
pub struct TokenBatchDto {
    /// Tokens in this batch.
    pub tokens: Vec<EditorTokenDto>,
    /// Whole range highlighted.
    pub complete: bool,
    /// Resume byte offset.
    pub nextFrom: u32,
}

/// A matching bracket pair.
#[derive(Debug, Clone, Copy, PartialEq, Eq, JsObject)]
pub struct BracketDto {
    /// Opening bracket range.
    pub open: ByteRangeDto,
    /// Closing bracket range.
    pub close: ByteRangeDto,
}

/// One diagnostic projected for the bridge.
#[derive(Debug, Clone, PartialEq, Eq, JsObject)]
pub struct DiagnosticDto {
    /// Editor-coordinates range.
    pub range: LineColRangeDto,
    /// Severity number 1 to 4.
    pub severity: u32,
    /// Message text.
    pub message: String,
    /// Source name.
    pub source: Option<String>,
    /// Diagnostic code as text.
    pub code: Option<String>,
}

impl From<scode_lsp::features::DiagnosticOut> for DiagnosticDto {
    fn from(v: scode_lsp::features::DiagnosticOut) -> Self {
        Self {
            range: v.range.into(),
            severity: v.severity as u32,
            message: v.message.to_string(),
            source: v.source.map(|s| s.to_string()),
            code: v.code.map(|s| s.to_string()),
        }
    }
}

/// One LSP server status row.
#[derive(Debug, Clone, PartialEq, Eq, JsObject)]
pub struct ServerStatusDto {
    /// Server id.
    pub serverId: String,
    /// Lifecycle state.
    pub state: ServerStateDto,
    /// Human-readable detail.
    pub detail: String,
    /// Outstanding requests.
    pub queueLen: u64,
    /// Consecutive failures.
    pub failures: u32,
}

impl From<scode_lsp::server::ServerStatus> for ServerStatusDto {
    fn from(v: scode_lsp::server::ServerStatus) -> Self {
        Self { serverId: v.server_id.to_string(), state: v.state.into(), detail: v.detail.to_string(), queueLen: v.queue_len as u64, failures: v.failures }
    }
}

/// One poll_events batch item, projected: completed-result payloads are summarised by kind (see spike report).
#[derive(Debug, Clone, PartialEq, JsObject)]
#[prop(tag = "kind")]
pub enum PollEventDto {
    /// Index produced rows.
    IndexReady {
        /// Project handle.
        project: u64,
        /// Project root.
        root: String,
        /// Indexed file count.
        files: u64,
        /// Initial scan finished.
        complete: bool,
        /// Engine name.
        engine: String,
    },
    /// Session restore finished.
    SessionRestored {
        /// Project handle.
        project: u64,
        /// Project root.
        root: String,
        /// Clean load.
        recovered: bool,
        /// Restored tab paths.
        tabs: Vec<String>,
        /// Recovery notice.
        notice: Option<String>,
    },
    /// Diagnostics arrived.
    DiagnosticsUpdated {
        /// Document handle.
        doc: u64,
        /// Diagnostics snapshot.
        diagnostics: Vec<DiagnosticDto>,
        /// Snapshot changed.
        changed: bool,
        /// Store generation.
        generation: u64,
    },
    /// LSP status changed.
    LspStatus {
        /// Project handle.
        project: u64,
        /// Server rows.
        status: Vec<ServerStatusDto>,
    },
    /// Async request completed; payload summarised.
    Completed {
        /// Request id.
        request: u64,
        /// Document handle.
        doc: u64,
        /// Issue revision.
        rev: u64,
        /// Result variant name.
        resultKind: String,
    },
    /// Completed results lost past the overflow bound.
    CompletedOverflow {
        /// Lost count.
        dropped: u64,
    },
    /// Stale or cancelled result dropped.
    StaleDropped {
        /// Request id.
        request: u64,
        /// Document handle.
        doc: u64,
        /// Issue revision.
        rev: u64,
        /// Current revision.
        currentRev: u64,
    },
    /// Disk conflict.
    Conflict {
        /// Document handle.
        doc: u64,
        /// Conflict view.
        view: ConflictDto,
    },
    /// Clean document reloaded.
    DocumentReloaded {
        /// Document handle.
        doc: u64,
        /// New revision.
        rev: u64,
    },
    /// Unopened path changed on disk.
    FileChanged {
        /// Project handle.
        project: u64,
        /// Changed path.
        path: String,
    },
    /// Rescan needed.
    RescanNeeded {
        /// Project handle.
        project: u64,
        /// Root to rescan.
        root: String,
    },
    /// Crash backup offered.
    BackupOffered {
        /// Original path.
        path: String,
        /// Backup path.
        backup: String,
    },
}

fn engine_name(e: scode_index::EngineId) -> String {
    match e {
        scode_index::EngineId::Fff => "fff".to_string(),
        scode_index::EngineId::Ignore => "ignore".to_string(),
    }
}

fn result_kind(r: &scode_app::CompletedResult) -> String {
    match r {
        scode_app::CompletedResult::Completion(_) => "completion".to_string(),
        scode_app::CompletedResult::Hover(_) => "hover".to_string(),
        scode_app::CompletedResult::Definition(_) => "definition".to_string(),
        scode_app::CompletedResult::References(_) => "references".to_string(),
        scode_app::CompletedResult::Rename(_) => "rename".to_string(),
        scode_app::CompletedResult::Format(_) => "format".to_string(),
        scode_app::CompletedResult::CodeActions(_) => "codeActions".to_string(),
        scode_app::CompletedResult::Error(e) => format!("error:{}", e.code.as_str()),
    }
}

fn poll_dto(ev: AppEvent) -> PollEventDto {
    match ev {
        AppEvent::IndexReady { project, root, files, complete, engine } => PollEventDto::IndexReady {
            project: project.as_u64(), root: root.to_string_lossy().into_owned(), files: files as u64, complete, engine: engine_name(engine),
        },
        AppEvent::SessionRestored { project, root, recovered, tabs, notice } => PollEventDto::SessionRestored {
            project: project.as_u64(), root: root.to_string_lossy().into_owned(), recovered,
            tabs: tabs.into_iter().map(|p| p.to_string_lossy().into_owned()).collect(), notice,
        },
        AppEvent::DiagnosticsUpdated { doc, diagnostics, changed, generation } => PollEventDto::DiagnosticsUpdated {
            doc: doc.as_u64(), diagnostics: diagnostics.into_iter().map(Into::into).collect(), changed, generation,
        },
        AppEvent::LspStatus { project, status } => PollEventDto::LspStatus {
            project: project.as_u64(), status: status.into_iter().map(Into::into).collect(),
        },
        AppEvent::Completed(c) => PollEventDto::Completed {
            request: c.request.as_u64(), doc: c.doc.as_u64(), rev: c.rev.as_u64(), resultKind: result_kind(&c.result),
        },
        AppEvent::CompletedOverflow { dropped } => PollEventDto::CompletedOverflow { dropped },
        AppEvent::StaleDropped { request, doc, rev, current_rev } => PollEventDto::StaleDropped {
            request: request.as_u64(), doc: doc.as_u64(), rev: rev.as_u64(), currentRev: current_rev.as_u64(),
        },
        AppEvent::Conflict { doc, view } => PollEventDto::Conflict { doc: doc.as_u64(), view: view.into() },
        AppEvent::DocumentReloaded { doc, rev } => PollEventDto::DocumentReloaded { doc: doc.as_u64(), rev: rev.as_u64() },
        AppEvent::FileChanged { project, path } => PollEventDto::FileChanged {
            project: project.as_u64(), path: path.to_string_lossy().into_owned(),
        },
        AppEvent::RescanNeeded { project, root } => PollEventDto::RescanNeeded {
            project: project.as_u64(), root: root.to_string_lossy().into_owned(),
        },
        AppEvent::BackupOffered { path, backup } => PollEventDto::BackupOffered {
            path: path.to_string_lossy().into_owned(), backup: backup.to_string_lossy().into_owned(),
        },
    }
}

/// The scode bridge module: a thin typed wrapper over scode-app with no logic.
#[module]
pub struct Scode;

#[module]
impl Scode {
    /// No-arg sync ping for bridge-overhead measurement.
    pub fn ping() -> u32 { 42 }

    /// No-arg async ping for bridge-overhead measurement.
    pub async fn ping_async() -> u32 { 42 }

    /// Opens a project; resolves with its handle. Trust is persisted.
    pub async fn open_project(root: String, trust: TrustDto) -> Result<u64, String> {
        call(|app| app.open_project(PathBuf::from(root).as_path(), trust.into()).map(|h| h.as_u64()))
    }

    /// Lists open documents of a project, in tab order.
    pub async fn documents(project: u64) -> Vec<DocumentInfoDto> {
        call(|app| Ok(app.documents(ProjectHandle::new(project)).into_iter().map(Into::into).collect()))
            .unwrap_or_default()
    }

    /// Quick-open scored file search; resolves with hits.
    pub async fn quick_open(project: u64, query: String, limit: u64) -> Result<Vec<PathMatchDto>, String> {
        call(|app| app.quick_open(ProjectHandle::new(project), &query, limit as usize).map(|xs| xs.into_iter().map(Into::into).collect()))
    }

    /// Workspace text search; resolves with the outcome.
    pub async fn search_workspace(project: u64, query: TextQueryDto) -> Result<WorkspaceSearchDto, String> {
        call(|app| {
            let out = app.search_workspace(ProjectHandle::new(project), &query.into(), CancelToken::new())?;
            Ok(WorkspaceSearchDto {
                files: out.report.files as u64,
                matches: out.report.matches as u64,
                truncated: out.report.truncated,
                cancelled: out.report.cancelled,
                partial: out.report.partial,
                binarySkipped: out.report.binary_skipped as u64,
                elapsedMs: out.report.elapsed.as_millis() as u64,
                results: out.matches.into_iter().map(Into::into).collect(),
            })
        })
    }

    /// Opens a document; sync, reads the file from disk.
    pub fn open_document(project: u64, path: String) -> Result<u64, String> {
        call(|app| app.open_document(ProjectHandle::new(project), PathBuf::from(path).as_path()).map(|h| h.as_u64()))
    }

    /// Applies programmatic edits to the mirror; sync.
    pub fn apply_edits(doc: u64, edits: Vec<TextEditDto>, origin: EditOriginDto) -> Result<Vec<TextEditDto>, String> {
        call(|app| {
            let core_edits: Vec<TextEdit> = edits.into_iter().map(Into::into).collect();
            app.apply_edits(DocHandle::new(doc), &core_edits, origin.into()).map(|xs| xs.into_iter().map(Into::into).collect())
        })
    }

    /// Highlights a byte range within a millisecond budget; sync.
    pub fn highlight(doc: u64, range: ByteRangeDto, budgetMs: u64) -> Result<TokenBatchDto, String> {
        call(|app| {
            app.highlight(DocHandle::new(doc), range.into(), Duration::from_millis(budgetMs)).map(|b| TokenBatchDto {
                tokens: b.tokens.into_iter().map(|t| EditorTokenDto { range: t.range.into(), kind: t.kind.into() }).collect(),
                complete: b.complete,
                nextFrom: b.next_from,
            })
        })
    }

    /// Fold byte ranges; sync.
    pub fn folds(doc: u64) -> Result<Vec<ByteRangeDto>, String> {
        call(|app| app.folds(DocHandle::new(doc)).map(|xs| xs.into_iter().map(Into::into).collect()))
    }

    /// Matching bracket pair at a byte offset; sync.
    pub fn bracket_at(doc: u64, offset: u32) -> Result<Option<BracketDto>, String> {
        call(|app| {
            app.bracket_at(DocHandle::new(doc), offset).map(|o| o.map(|(a, b)| BracketDto { open: a.into(), close: b.into() }))
        })
    }

    /// Finds matches in one document; sync.
    pub fn find_in_document(doc: u64, query: FindQueryDto) -> Result<Vec<FindMatchDto>, String> {
        call(|app| app.find_in_document(DocHandle::new(doc), &query.into()).map(|xs| xs.into_iter().map(Into::into).collect()))
    }

    /// Replaces matches in one document; sync.
    pub fn replace_in_document(doc: u64, query: FindQueryDto, replacement: String, scope: ReplaceScopeDto) -> Result<Vec<TextEditDto>, String> {
        call(|app| {
            app.replace_in_document(DocHandle::new(doc), &query.into(), &replacement, scope.into()).map(|xs| xs.into_iter().map(Into::into).collect())
        })
    }

    /// Polls core events for up to timeoutMs; sync, so pass 0 from the engine thread.
    pub fn poll_events(timeoutMs: u64) -> Vec<PollEventDto> {
        call(|app| Ok(app.poll_events(Duration::from_millis(timeoutMs)).into_iter().map(poll_dto).collect()))
            .unwrap_or_default()
    }

    /// Saves one document; resolves with the report.
    pub async fn save_document(doc: u64) -> Result<SaveReportDto, String> {
        call(|app| app.save_document(DocHandle::new(doc)).map(Into::into))
    }

    /// Closes a project under a dirty policy; resolves with the report.
    pub async fn close_project(project: u64, dirty: DirtyDto) -> Result<CloseReportDto, String> {
        call(|app| app.close_project(ProjectHandle::new(project), dirty.into()).map(Into::into))
    }
}

/// Keeps the pending-request and code-action types referenced for the audit build.
pub fn _audit_refs(_: Option<ConflictResolution>) {}

/// The scode-native set.
#[native_module("scode-native")]
fn native(registry: &mut Registry) {
    registry.module::<Scode>();
}
