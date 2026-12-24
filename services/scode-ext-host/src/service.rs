//! The [`Dispatch`] `scode-ext-host` runs: the ops of the brief mapped onto `scode-ext`.
//!
//! Operations (`scode-ipc/v1`, JSON only, no payload; custom ops travel as `{"custom":"<name>"}`):
//!
//! | op | params | result |
//! |---|---|---|
//! | `install` | `{ id?, grants?, scope, source, workspaceId? }` — reads the next `.scx` on fd 0; omitted `grants` is `[]` (a package that requests anything is then `E_PERMISSION`), `scope` and `source` are required (`E_PARSE`), a `workspace:<id>` scope needs `workspaceId == <id>` (`E_PERMISSION`) | `{ id, name, version, grants, digest, receipt, installed }` (`digest` = `sha256:<hex>` of `manifest \|\| component`, named by every receipt) |
//! | `activate` | `{ id }` | `{ id, active }` |
//! | `call` | `{ id, op, params, workspaceId? }` | `{ id, result }` (the guest's JSON text) |
//! | `event` | `{ id: "x" \| "*", event: { kind, fields }, workspaceId? }` | `{ delivered, skipped, skippedReasons, failed }` (`skipped`: the ids not visited; `skippedReasons[id]`: `inactive`, `not_visited` (the broadcast was cancelled) or `scope` (a `workspace:<id>` extension in a broadcast for another workspace)) |
//! | `deactivate` | `{ id }` | `{ id, active }` (drops the document snapshot) |
//! | `document` | `{ doc?: { uri, language-id, revision }, text, more?, workspaceId? }` | `{ bytes, final }` |
//! | `receipts` | `{}` | `{ receipts, ndjson }` |
//! | `status` | `{}` | `{ installed, active, receipts, memtag, threads, epochTicks, … }` |
//! | `close` | `{ id }` | `{ closed, installed, active }` |
//! | `selftest` | `{}` (only with `--sandbox`) | the sandbox checks as JSON |
//!
//! Scope: every request that exercises a grant on behalf of an extension checks the scope of its
//! receipts. `workspace:<id>` requires `workspaceId == <id>` on `install`, `call`, `event` (a
//! broadcast skips the extension instead) and on the `document` that is read; `roots:<pattern>`
//! is checked against the uri of the pushed document inside `editor.read`, so a push is never
//! refused and an out-of-scope extension answers `E_PERMISSION "editor.read outside the granted
//! scope"` while a global one reads the same document.
//!
//! Lifecycle: `install` compiles the component (safe `Component::new`; `Component::deserialize`
//! is `unsafe` in wasmtime 50.0.4 and is never called), checks imports, proves it instantiates,
//! and keeps the compiled component plus the grants — that is the inactive registration.
//! `activate` builds a fresh store from it under a `runner::Runner` holding one slot of the
//! process-wide `Cap` (≤ 8 active); `deactivate` drops the runner and with it the decoded linear
//! memory. Every instantiation runs under the ticker, so a start function that loops or blocks
//! on `editor.read` is trapped `epoch` at the activation budget. Faults are sticky in the runner
//! until `close` or a re-`install`.

use std::io::Read;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use scode_ext::capability::{Capability, Event, authorize, has, redact_event};
use scode_ext::receipt::{
    ConsentReceipt, Ed25519Verifier, NoVerifier, ReceiptLog, Source, Verifier,
};
use scode_ext::runner::{Backend, Cap, Fault, Poll, Runner, State};
use scode_ext::scope::{self, MAX_WORKSPACE_ID_BYTES, Scope};
use scode_ext::wasm::{Host, HostBackend, Instance, Limits, OP_EDITOR_READ};
use scode_proto::{ErrorCode, ScodeError, ScodeResult};
use scode_service::child::{Answer, CancelHook, Dispatch};
use scode_service::ipc::{Op, WireError};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use wasmtime::component::Component;

use crate::document::{DocId, Document, DocumentHandle, MAX_TEXT_BYTES};
use crate::epoch::Ticker;
use crate::install::read_package;

/// Maximum guest reply (`call`), bytes.
pub const MAX_REPLY_BYTES: usize = 256 * 1024;
/// Maximum operation name.
pub const MAX_OP_BYTES: usize = 64;
/// Maximum install id.
pub const MAX_ID_BYTES: usize = 64;
/// Runner watchdog; the ticker kills at the same mark.
pub const RUNNER_DEADLINE_MS: u64 = 2_000;
/// Threads this process is known to have once it serves requests: main, worker, ticker.
pub const KNOWN_THREADS: usize = 3;
/// The host's `editor.read` grant refusal, relayed verbatim by a guest as its error string.
const DENIED_PREFIX: &str = "denied: editor.read not granted";
/// The message a scope refusal surfaces as (the refusal text travels in the detail).
const DENIED_BY_SCOPE: &str = "editor.read outside the granted scope";
/// Why an extension in `skipped` was not visited.
const SKIP_INACTIVE: &str = "inactive";
const SKIP_NOT_VISITED: &str = "not_visited";
const SKIP_SCOPE: &str = "scope";
/// The dev-only panic hook op (debug builds started with `--allow-unsigned`).
const DEV_PANIC: &str = "dev.panic";

/// Which packages the host accepts.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PackageVerifier {
    /// Default: the Ed25519 slot (`E_PERMISSION "package is unsigned"` without a signature).
    Ed25519,
    /// `--allow-unsigned`: `NoVerifier`, for tests and local development.
    AllowUnsigned,
}

/// Wire form of `scode_ext::wasm::Limits` (the `--limits <json>` argv knob).
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LimitsDto {
    /// Fuel per call and per activation.
    pub fuel_per_call: u64,
    /// Wall budget of one call, in milliseconds.
    pub epoch_deadline_ms: u64,
    /// Wall budget of `editor.read`, in milliseconds.
    pub editor_read_deadline_ms: u64,
    /// Linear memory cap in pages.
    pub memory_pages: u32,
    /// Activation budget, in milliseconds.
    pub activation_budget_ms: u64,
    /// Hard kill for an activation still running, in milliseconds.
    pub activation_kill_ms: u64,
    /// Also accept `wasi:*` imports, bound to the empty context.
    pub empty_wasi: bool,
}

impl From<LimitsDto> for Limits {
    fn from(dto: LimitsDto) -> Self {
        Self {
            fuel_per_call: dto.fuel_per_call,
            epoch_deadline_ms: dto.epoch_deadline_ms,
            editor_read_deadline_ms: dto.editor_read_deadline_ms,
            memory_pages: dto.memory_pages,
            activation_budget_ms: dto.activation_budget_ms,
            activation_kill_ms: dto.activation_kill_ms,
            empty_wasi: dto.empty_wasi,
        }
    }
}

impl From<Limits> for LimitsDto {
    fn from(limits: Limits) -> Self {
        Self {
            fuel_per_call: limits.fuel_per_call,
            epoch_deadline_ms: limits.epoch_deadline_ms,
            editor_read_deadline_ms: limits.editor_read_deadline_ms,
            memory_pages: limits.memory_pages,
            activation_budget_ms: limits.activation_budget_ms,
            activation_kill_ms: limits.activation_kill_ms,
            empty_wasi: limits.empty_wasi,
        }
    }
}

/// Startup options.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Options {
    /// Package policy.
    pub verifier: PackageVerifier,
    /// Answer `selftest` (the binary was started with `--sandbox`).
    pub selftest: bool,
    /// wasmtime limits.
    pub limits: Limits,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            verifier: PackageVerifier::Ed25519,
            selftest: false,
            limits: Limits::default(),
        }
    }
}

#[derive(Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "lowercase")]
enum Job {
    Activate,
    Call { name: String, json: String },
    Event { json: String },
    Deactivate,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum Envelope {
    Ok { ok: String },
    Err { err: WireError },
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct InstallParams {
    #[serde(default)]
    id: Option<String>,
    #[serde(default)]
    grants: Option<Vec<Capability>>,
    #[serde(default)]
    scope: Option<String>,
    #[serde(default)]
    source: Option<Source>,
    #[serde(default, rename = "workspaceId")]
    workspace_id: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct IdParams {
    id: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CallParams {
    id: String,
    op: String,
    #[serde(default)]
    params: Value,
    #[serde(default, rename = "workspaceId")]
    workspace_id: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct EventParams {
    id: String,
    event: EventDto,
    #[serde(default, rename = "workspaceId")]
    workspace_id: Option<String>,
}

#[derive(Deserialize)]
struct EventDto {
    kind: String,
    #[serde(default)]
    fields: serde_json::Map<String, Value>,
}

impl TryFrom<EventDto> for Event {
    type Error = ScodeError;

    fn try_from(dto: EventDto) -> ScodeResult<Self> {
        let mut event = Event::new(scode_ext::capability::EventKind::parse(&dto.kind)?);
        for (key, value) in dto.fields {
            event = event.with_field(&key, value);
        }
        Ok(event)
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct DocumentParams {
    #[serde(default)]
    doc: Option<DocId>,
    text: String,
    #[serde(default)]
    more: bool,
    #[serde(default, rename = "workspaceId")]
    workspace_id: Option<String>,
}

struct PendingDocument {
    id: DocId,
    workspace_id: Option<String>,
    text: String,
}

struct EditorBackend {
    document: DocumentHandle,
    reads: Arc<AtomicU64>,
    scope: Scope,
}

impl HostBackend for EditorBackend {
    fn editor_read(
        &mut self,
        start_line: u32,
        start_col: u32,
        end_line: u32,
        end_col: u32,
    ) -> Result<String, String> {
        self.reads.fetch_add(1, Ordering::Relaxed);
        let guard = self.document.lock().unwrap_or_else(|e| e.into_inner());
        match guard.as_ref() {
            Some(document) => match self
                .scope
                .refusal(&document.id.uri, document.workspace_id.as_deref())
            {
                Some(refusal) => Err(refusal),
                None => document
                    .read_range(start_line, start_col, end_line, end_col)
                    .map_err(|error| error.message),
            },
            None => Err("no document".to_owned()),
        }
    }
}

/// One call of the guest, run synchronously inside [`Backend::start`].
struct InstanceBackend {
    instance: Option<Instance>,
    result: Option<Result<String, Fault>>,
}

impl InstanceBackend {
    fn new(
        host: &Host,
        component: &Component,
        grants: &[Capability],
        scope: &Scope,
        document: DocumentHandle,
        reads: Arc<AtomicU64>,
    ) -> ScodeResult<Self> {
        let instance = Instance::new(
            host,
            component,
            Box::new(EditorBackend {
                document,
                reads,
                scope: scope.clone(),
            }),
            grants,
        )?;
        Ok(Self {
            instance: Some(instance),
            result: None,
        })
    }
}

impl Backend for InstanceBackend {
    fn start(&mut self, request: &str) -> Result<(), Fault> {
        let job: Job = serde_json::from_str(request)
            .map_err(|error| Fault::new("protocol").with_detail(format!("job: {error}")))?;
        let outcome = match self.instance.as_mut() {
            None => Err(Fault::new("unavailable").with_detail("instance dropped")),
            Some(instance) => run_job(instance, job),
        };
        match outcome {
            Ok(Ok(reply)) => {
                self.result = Some(Ok(format!(
                    "{{\"ok\":{}}}",
                    serde_json::to_string(&reply).unwrap_or_else(|_| "\"\"".to_owned())
                )));
                Ok(())
            }
            Ok(Err(error)) => {
                self.result = Some(Ok(format!(
                    "{{\"err\":{}}}",
                    serde_json::to_string(&WireError::from_scode(&error))
                        .unwrap_or_else(|_| "{}".to_owned())
                )));
                Ok(())
            }
            Err(fault) => Err(fault),
        }
    }

    fn poll(&mut self) -> Poll {
        self.result.take().map_or(Poll::Pending, Poll::Done)
    }

    fn cancel(&mut self) {
        self.instance = None;
    }
}

fn run_job(instance: &mut Instance, job: Job) -> Result<Result<String, ScodeError>, Fault> {
    let outcome = match job {
        Job::Activate => instance.activate().map(|()| String::new()),
        Job::Call { name, json } => instance.call(&name, &json),
        Job::Event { json } => instance.on_event(&json).map(|()| String::new()),
        Job::Deactivate => {
            instance.deactivate();
            Ok(String::new())
        }
    };
    match outcome {
        Ok(reply) => Ok(Ok(reply)),
        Err(error) => match instance.fault() {
            Some(fault) => Err(fault.clone()),
            None => Ok(Err(error)),
        },
    }
}

struct Installed {
    id: String,
    name: String,
    version: String,
    component: Component,
    grants: Vec<Capability>,
    scope: Scope,
    runner: Option<Runner<InstanceBackend>>,
    editor_reads: Arc<AtomicU64>,
    calls: u64,
}

/// The dispatch of the `scode-ext-host` binary.
pub struct HostService {
    host: Host,
    ticker: Ticker,
    cap: Cap,
    installed: Vec<Installed>,
    receipts: ReceiptLog,
    document: DocumentHandle,
    pending_document: Option<PendingDocument>,
    packages: Box<dyn Read + Send>,
    options: Options,
    hook: Option<CancelHook>,
}

impl std::fmt::Debug for HostService {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("HostService")
            .field("installed", &self.installed.len())
            .field("active", &self.active())
            .field("options", &self.options)
            .finish()
    }
}

impl HostService {
    /// A host with default options reading packages from `packages` (fd 0 in the binary).
    pub fn new(packages: impl Read + Send + 'static) -> ScodeResult<Self> {
        Self::with_options(packages, Options::default())
    }

    /// A host with explicit options.
    pub fn with_options(
        packages: impl Read + Send + 'static,
        options: Options,
    ) -> ScodeResult<Self> {
        Self::with_document(packages, options, crate::document::new_handle())
    }

    /// A host whose document slot is the embedder's (`document` replaces it on every push).
    pub fn with_document(
        packages: impl Read + Send + 'static,
        options: Options,
        document: DocumentHandle,
    ) -> ScodeResult<Self> {
        let host = Host::new(options.limits)?;
        let ticker = Ticker::spawn(host.clone());
        Ok(Self {
            host,
            ticker,
            cap: Cap::new(),
            installed: Vec::new(),
            receipts: ReceiptLog::new(),
            document,
            pending_document: None,
            packages: Box::new(packages),
            options,
            hook: None,
        })
    }

    /// The ticker (clock, ticks, idle-exit state).
    #[must_use]
    pub fn ticker(&self) -> &Ticker {
        &self.ticker
    }

    /// Activated extensions that are not quarantined.
    fn active(&self) -> usize {
        self.installed
            .iter()
            .filter(|entry| {
                entry
                    .runner
                    .as_ref()
                    .is_some_and(|runner| runner.state() != State::Quarantined)
            })
            .count()
    }

    fn entry(&self, id: &str) -> ScodeResult<usize> {
        self.installed
            .iter()
            .position(|e| e.id == id)
            .ok_or_else(|| {
                ScodeError::new(
                    ErrorCode::NotFound,
                    format!("extension {id:?} is not installed"),
                )
            })
    }

    fn install(&mut self, params: &Value) -> ScodeResult<Value> {
        self.ticker.activity();
        let params: InstallParams =
            parse_params(params, &["id", "grants", "scope", "source", "workspaceId"])?;
        validate_workspace_id(params.workspace_id.as_deref())?;
        let package = read_package(&mut self.packages)?;
        match self.options.verifier {
            PackageVerifier::Ed25519 => Ed25519Verifier.verify(&package)?,
            PackageVerifier::AllowUnsigned => NoVerifier.verify(&package)?,
        }
        let id = params
            .id
            .or_else(|| package.manifest().ok().map(|m| m.name.clone()))
            .ok_or_else(|| ScodeError::new(ErrorCode::Parse, "install needs an id"))?;
        validate_id(&id)?;
        let manifest = package.manifest()?;
        let requested = manifest.capabilities.clone();
        let grants = params.grants.unwrap_or_default();
        authorize(&requested, &grants)?;
        let scope = Scope::parse(
            &params
                .scope
                .clone()
                .ok_or_else(|| ScodeError::new(ErrorCode::Parse, "install needs a scope"))?,
        )?;
        if let Some(required) = scope.workspace_mismatch(params.workspace_id.as_deref()) {
            return Err(workspace_required(
                &scope,
                required,
                "install",
                params.workspace_id.as_deref(),
            ));
        }
        let source = params
            .source
            .ok_or_else(|| ScodeError::new(ErrorCode::Parse, "install needs a source"))?;
        let component = self.host.compile_bytes(&package.component_bytes)?;
        self.host.check_imports(&component)?;
        let trial = self
            .instantiate(&component, &grants, &scope, Arc::new(AtomicU64::new(0)))
            .map_err(|error| {
                ScodeError::new(
                    error.code,
                    format!("extension does not instantiate: {}", error.message),
                )
                .with_detail(error.detail.unwrap_or_default())
            })?;
        drop(trial);
        let digest = package_digest(&package);
        let mut produced = ReceiptLog::new();
        for capability in &grants {
            produced.append(ConsentReceipt {
                extension: manifest.name.clone(),
                version: manifest.version.clone(),
                digest: digest.clone(),
                capability: *capability,
                scope: scope.text().to_owned(),
                granted_at_ms: self.ticker.wall_ms(),
                source,
            })?;
        }
        let ndjson = String::from_utf8(produced.to_ndjson()?)
            .map_err(|_| ScodeError::internal("receipt log not UTF-8"))?;
        let installed = self.installed.iter().position(|e| e.id == id);
        for receipt in produced.receipts() {
            self.receipts.append(receipt.clone())?;
        }
        if let Some(at) = installed {
            self.installed.remove(at);
        }
        let installed = self.installed.len() + 1;
        self.installed.push(Installed {
            id: id.clone(),
            name: manifest.name.clone(),
            version: manifest.version.clone(),
            component,
            grants: grants.clone(),
            scope: scope.clone(),
            runner: None,
            editor_reads: Arc::new(AtomicU64::new(0)),
            calls: 0,
        });
        self.ticker.set_active(self.active());
        Ok(json!({
            "id": id,
            "name": manifest.name,
            "version": manifest.version,
            "grants": grants,
            "digest": digest,
            "receipt": ndjson,
            "installed": installed,
        }))
    }

    fn instantiate(
        &self,
        component: &Component,
        grants: &[Capability],
        scope: &Scope,
        reads: Arc<AtomicU64>,
    ) -> ScodeResult<InstanceBackend> {
        let _in_flight = self.ticker.enter();
        InstanceBackend::new(
            &self.host,
            component,
            grants,
            scope,
            Arc::clone(&self.document),
            reads,
        )
    }

    fn activate(&mut self, params: &Value, generation: u32) -> ScodeResult<Value> {
        self.ticker.activity();
        let params: IdParams = parse_params(params, &["id"])?;
        let at = self.entry(&params.id)?;
        if self.installed[at].runner.is_some() {
            if let Some(fault) = self.installed[at].runner.as_ref().and_then(Runner::fault) {
                return Err(fault.to_error());
            }
            return Err(ScodeError::conflict(format!(
                "extension {:?} is already active",
                params.id
            )));
        }
        let backend = self.instantiate(
            &self.installed[at].component,
            &self.installed[at].grants,
            &self.installed[at].scope,
            Arc::clone(&self.installed[at].editor_reads),
        )?;
        let mut runner = Runner::new(&self.cap, backend, RUNNER_DEADLINE_MS)?;
        let outcome = drive(
            &self.ticker,
            self.hook.as_ref(),
            &mut runner,
            Job::Activate,
            generation,
        );
        self.installed[at].runner = Some(runner);
        if self.cancelled(generation) {
            self.cancelled_at(at);
            return Err(cancelled_while_in_flight());
        }
        match outcome {
            Ok(Envelope::Ok { .. }) => {
                let active = self.active();
                self.ticker.set_active(active);
                Ok(json!({ "id": params.id, "active": active }))
            }
            Ok(Envelope::Err { err }) => Err(err.to_scode()),
            Err(error) => Err(error),
        }
    }

    fn call(&mut self, params: &Value, generation: u32) -> ScodeResult<Value> {
        self.ticker.activity();
        let params: CallParams = parse_params(params, &["id", "op", "params", "workspaceId"])?;
        validate_workspace_id(params.workspace_id.as_deref())?;
        if params.op.is_empty() || params.op.len() > MAX_OP_BYTES {
            return Err(ScodeError::new(
                ErrorCode::Parse,
                "op name must be 1..=64 bytes",
            ));
        }
        let json = match &params.params {
            Value::String(text) => text.clone(),
            Value::Null => "{}".to_owned(),
            other => serde_json::to_string(other)
                .map_err(|error| ScodeError::internal(format!("params: {error}")))?,
        };
        let at = self.entry(&params.id)?;
        if let Some(required) = self.installed[at]
            .scope
            .workspace_mismatch(params.workspace_id.as_deref())
        {
            return Err(workspace_required(
                &self.installed[at].scope,
                required,
                "call",
                params.workspace_id.as_deref(),
            ));
        }
        let (outcome, cancelled) = {
            let runner = self.installed[at].runner.as_mut().ok_or_else(|| {
                ScodeError::new(ErrorCode::Permission, "extension is not activated")
            })?;
            let outcome = drive(
                &self.ticker,
                self.hook.as_ref(),
                runner,
                Job::Call {
                    name: params.op.clone(),
                    json,
                },
                generation,
            );
            (outcome, self.cancelled(generation))
        };
        self.installed[at].calls += 1;
        if cancelled {
            self.cancelled_at(at);
        }
        let active = self.active();
        self.ticker.set_active(active);
        if cancelled {
            return Err(cancelled_while_in_flight());
        }

        let reply = match outcome? {
            Envelope::Ok { ok } => ok,
            Envelope::Err { err } => {
                if params.op == OP_EDITOR_READ && err.message.contains(DENIED_PREFIX) {
                    return Err(ScodeError::new(
                        ErrorCode::Permission,
                        "editor.read not granted",
                    ));
                }
                if params.op == OP_EDITOR_READ && err.message.contains(scope::REFUSAL_PREFIX) {
                    return Err(ScodeError::new(ErrorCode::Permission, DENIED_BY_SCOPE)
                        .with_detail(err.message));
                }
                return Err(err.to_scode());
            }
        };
        if reply.len() > MAX_REPLY_BYTES {
            return Err(ScodeError::new(
                ErrorCode::Parse,
                format!("reply over {MAX_REPLY_BYTES} bytes"),
            ));
        }
        Ok(json!({ "id": params.id, "result": reply }))
    }

    fn event(&mut self, params: &Value, generation: u32) -> ScodeResult<Value> {
        let params: EventParams = parse_params(params, &["id", "event", "workspaceId"])?;
        validate_workspace_id(params.workspace_id.as_deref())?;
        let event: Event = params.event.try_into()?;
        let broadcast = params.id == "*";
        let targets: Vec<usize> = if broadcast {
            (0..self.installed.len()).collect()
        } else {
            vec![self.entry(&params.id)?]
        };
        let mut delivered = Vec::new();
        let mut skipped = Vec::new();
        let mut reasons = serde_json::Map::new();
        let mut failed = Vec::new();
        for at in targets {
            let id = self.installed[at].id.clone();
            if self.cancelled(generation) {
                reasons.insert(id.clone(), SKIP_NOT_VISITED.into());
                skipped.push(id);
                continue;
            }
            if let Some(required) = self.installed[at]
                .scope
                .workspace_mismatch(params.workspace_id.as_deref())
            {
                if !broadcast {
                    return Err(workspace_required(
                        &self.installed[at].scope,
                        required,
                        "event",
                        params.workspace_id.as_deref(),
                    ));
                }
                reasons.insert(id.clone(), SKIP_SCOPE.into());
                skipped.push(id);
                continue;
            }
            let removed;
            let outcome = {
                let entry = &mut self.installed[at];
                let Some(runner) = entry.runner.as_mut() else {
                    reasons.insert(id.clone(), SKIP_INACTIVE.into());
                    skipped.push(id);
                    continue;
                };
                let mut event = event.clone();
                removed = redact_event(&mut event, &entry.grants);
                let json = serde_json::to_string(&event)
                    .map_err(|error| ScodeError::internal(format!("event: {error}")))?;
                drive(
                    &self.ticker,
                    self.hook.as_ref(),
                    runner,
                    Job::Event { json },
                    generation,
                )
            };
            let active = self.active();
            self.ticker.set_active(active);
            let cancelled = self.cancelled(generation);
            if cancelled {
                self.cancelled_at(at);
                failed.push(json!({ "id": id, "error": WireError::new(
                    ErrorCode::Cancelled, "cancelled", Some("cancelled while in flight".to_owned())) }));
                continue;
            }
            match outcome {
                Ok(Envelope::Ok { .. }) => delivered.push(json!({ "id": id, "removed": removed })),
                Ok(Envelope::Err { err }) => failed.push(json!({ "id": id, "error": err })),
                Err(error) => {
                    failed.push(json!({ "id": id, "error": WireError::from_scode(&error) }))
                }
            }
        }
        Ok(json!({
            "delivered": delivered,
            "skipped": skipped,
            "skippedReasons": reasons,
            "failed": failed,
        }))
    }

    fn deactivate(&mut self, params: &Value, generation: u32) -> ScodeResult<Value> {
        self.ticker.activity();
        let params: IdParams = parse_params(params, &["id"])?;
        let at = self.entry(&params.id)?;
        self.deactivate_at(at, generation)?;
        let active = self.active();
        self.ticker.set_active(active);
        Ok(json!({ "id": params.id, "active": active }))
    }

    fn deactivate_at(&mut self, at: usize, generation: u32) -> ScodeResult<()> {
        let quarantined = self.installed[at]
            .runner
            .as_ref()
            .is_some_and(|runner| runner.state() == State::Quarantined);
        if quarantined {
            return Ok(());
        }
        if let Some(mut runner) = self.installed[at].runner.take() {
            let _ = drive(
                &self.ticker,
                self.hook.as_ref(),
                &mut runner,
                Job::Deactivate,
                generation,
            );
        }
        *self.document.lock().unwrap_or_else(|e| e.into_inner()) = None;
        Ok(())
    }

    fn close(&mut self, params: &Value, generation: u32) -> ScodeResult<Value> {
        self.ticker.activity();
        let params: IdParams = parse_params(params, &["id"])?;
        let at = self.entry(&params.id)?;
        self.deactivate_at(at, generation)?;
        self.installed.remove(at);
        let active = self.active();
        self.ticker.set_active(active);
        Ok(json!({
            "closed": params.id,
            "installed": self.installed.len(),
            "active": active,
        }))
    }

    fn document(&mut self, params: &Value) -> ScodeResult<Value> {
        self.ticker.activity();
        let params: DocumentParams = parse_params(params, &["doc", "text", "more", "workspaceId"])?;
        validate_workspace_id(params.workspace_id.as_deref())?;
        if !self
            .installed
            .iter()
            .any(|entry| has(&entry.grants, Capability::EditorRead))
        {
            return Err(ScodeError::new(
                ErrorCode::Permission,
                "no installed extension holds editor.read",
            ));
        }
        let (id, workspace_id, text) = match (self.pending_document.take(), params.doc) {
            (None, None) => {
                return Err(ScodeError::new(
                    ErrorCode::Parse,
                    "the first document chunk needs doc",
                ));
            }
            (None, Some(id)) => (id, params.workspace_id, params.text),
            (Some(mut pending), maybe_id) => {
                if maybe_id.is_some() {
                    return Err(ScodeError::conflict("a chunked document is still open"));
                }
                if let Some(workspace_id) = params.workspace_id
                    && Some(&workspace_id) != pending.workspace_id.as_ref()
                {
                    return Err(ScodeError::conflict(
                        "a chunked document is still open for another workspace",
                    ));
                }
                pending.text.push_str(&params.text);
                (pending.id, pending.workspace_id, pending.text)
            }
        };
        if text.len() > MAX_TEXT_BYTES {
            return Err(ScodeError::new(
                ErrorCode::Parse,
                format!("document text over {MAX_TEXT_BYTES} bytes"),
            ));
        }
        if params.more {
            let bytes = text.len();
            self.pending_document = Some(PendingDocument {
                id,
                workspace_id,
                text,
            });
            return Ok(json!({ "bytes": bytes, "final": false }));
        }
        let document = Document::new(id, Arc::from(text))?.with_workspace_id(workspace_id);
        *self.document.lock().unwrap_or_else(|e| e.into_inner()) = Some(Arc::new(document.clone()));
        Ok(json!({ "bytes": document.text.len(), "final": true, "revision": document.id.revision }))
    }

    fn receipts(&mut self) -> ScodeResult<Value> {
        let ndjson = String::from_utf8(self.receipts.to_ndjson()?)
            .map_err(|_| ScodeError::internal("receipt log not UTF-8"))?;
        Ok(json!({ "receipts": self.receipts.receipts(), "ndjson": ndjson }))
    }

    fn status(&mut self) -> ScodeResult<Value> {
        let extensions: Vec<Value> = self
            .installed
            .iter()
            .map(|entry| {
                json!({
                    "id": entry.id,
                    "name": entry.name,
                    "version": entry.version,
                    "scope": entry.scope.text(),
                    "active": entry.runner.is_some(),
                    "calls": entry.calls,
                    "editorReads": entry.editor_reads.load(Ordering::Relaxed),
                    "fault": entry.runner.as_ref().and_then(Runner::fault).map(|fault| fault.reason.clone()),
                    "faultDetail": entry
                        .runner
                        .as_ref()
                        .and_then(Runner::fault)
                        .and_then(|fault| fault.detail.clone()),
                })
            })
            .collect();
        Ok(json!({
            "installed": self.installed.len(),
            "active": self.active(),
            "receipts": self.receipts.len(),
            "memtag": Value::Null,
            "threads": KNOWN_THREADS,
            "epochTicks": self.ticker.ticks(),
            "kills": self.ticker.kills(),
            "idleExitArmed": self.ticker.idle_armed(),
            "extensions": extensions,
        }))
    }

    fn selftest(&mut self) -> ScodeResult<Value> {
        if !self.options.selftest {
            return Err(ScodeError::new(
                ErrorCode::Permission,
                "selftest requires --sandbox",
            ));
        }
        let read = match std::fs::read("/etc/hostname") {
            Ok(_) => "ok".to_owned(),
            Err(error) => errno_name(&error),
        };
        let bind = match std::net::UdpSocket::bind("127.0.0.1:0") {
            Ok(_) => "ok".to_owned(),
            Err(error) => errno_name(&error),
        };
        let exec = match std::process::Command::new("/bin/true").status() {
            Ok(status) => format!("ok:{status}"),
            Err(error) => errno_name(&error),
        };
        let memfd = scode_service::child::sealed_memfd("scode-ext-host-selftest", b"x")
            .map(|_| "ok".to_owned())
            .unwrap_or_else(|error| error.message);
        let thread = std::thread::Builder::new()
            .spawn(|| 7)
            .and_then(|handle| handle.join().map_err(|_| std::io::Error::other("join")))
            .map(|value| format!("ok:{value}"))
            .unwrap_or_else(|error| errno_name(&error));
        Ok(json!({
            "read": { "got": read, "expected": "EPERM|EACCES", "pass": matches!(read.as_str(), "EPERM" | "EACCES") },
            "bind": { "got": bind, "expected": "EPERM", "pass": bind == "EPERM" },
            "exec": { "got": exec, "expected": "EPERM", "pass": exec == "EPERM" },
            "memfd": { "got": memfd, "expected": "ok", "pass": memfd == "ok" },
            "thread": { "got": thread, "expected": "ok:7", "pass": thread == "ok:7" },
        }))
    }

    /// A cancelled call faulted its instance (the epoch push traps the guest): the extension
    /// is deactivated, not quarantined — the cancel was the host's decision.
    fn cancelled_at(&mut self, at: usize) {
        self.installed[at].runner = None;
        let active = self.active();
        self.ticker.set_active(active);
    }

    fn cancelled(&self, generation: u32) -> bool {
        self.hook
            .as_ref()
            .is_some_and(|hook| hook.is_cancelled(generation))
    }
}

impl Dispatch for HostService {
    fn call(&mut self, request: &scode_service::ipc::Request) -> ScodeResult<Answer> {
        let _serving = self.ticker.serving();
        let generation = request.generation;
        let result = match &request.op {
            Op::Status => self.status(),
            Op::Custom(name) => match name.as_str() {
                "install" => self.install(&request.params),
                "activate" => self.activate(&request.params, generation),
                "call" => self.call(&request.params, generation),
                "event" => self.event(&request.params, generation),
                "deactivate" => self.deactivate(&request.params, generation),
                "document" => self.document(&request.params),
                "receipts" => self.receipts(),
                "close" => self.close(&request.params, generation),
                "selftest" => self.selftest(),
                DEV_PANIC => self.dev_panic(),
                other => Err(ScodeError::new(
                    ErrorCode::Parse,
                    format!("unknown op {other:?}"),
                )),
            },
            other => Err(ScodeError::new(
                ErrorCode::Parse,
                format!("unknown op {other:?}"),
            )),
        };
        result.map(Answer::from)
    }

    fn set_cancel_hook(&mut self, hook: CancelHook) {
        self.hook = Some(hook);
    }
}

impl HostService {
    #[cfg(debug_assertions)]
    fn dev_panic(&mut self) -> ScodeResult<Value> {
        if self.options.verifier != PackageVerifier::AllowUnsigned {
            return Err(ScodeError::new(ErrorCode::NotFound, "unknown op"));
        }
        panic!("dev.panic requested");
    }

    #[cfg(not(debug_assertions))]
    fn dev_panic(&mut self) -> ScodeResult<Value> {
        Err(ScodeError::new(ErrorCode::NotFound, "unknown op"))
    }
}

/// why: the interrupt that stops a cancelled call or activation arrives as an epoch trap, which
/// the instance records as an `epoch` fault (`E_TIMEOUT`); the caller cancelled, so the answer is
/// `E_CANCELLED`.
fn cancelled_while_in_flight() -> ScodeError {
    ScodeError::new(ErrorCode::Cancelled, "cancelled")
        .with_detail("cancelled while in flight".to_owned())
}

fn drive(
    ticker: &Ticker,
    hook: Option<&CancelHook>,
    runner: &mut Runner<InstanceBackend>,
    job: Job,
    generation: u32,
) -> ScodeResult<Envelope> {
    let request = serde_json::to_string(&job)
        .map_err(|error| ScodeError::internal(format!("job: {error}")))?;
    let _in_flight = ticker.enter();
    let _tracked = hook.map(|hook| {
        let ticker = ticker.clone();
        hook.track(generation, move || ticker.interrupt())
    });
    let now = ticker.now_ms();
    runner.submit(request, now)?;
    let reply = match runner.poll(now) {
        Some(Ok(reply)) => reply,
        Some(Err(fault)) => return Err(fault.to_error()),
        None => return Err(ScodeError::internal("runner produced no result")),
    };
    serde_json::from_str(&reply).map_err(|error| ScodeError::internal(format!("envelope: {error}")))
}

fn parse_params<T: serde::de::DeserializeOwned>(
    params: &Value,
    allowed: &[&str],
) -> ScodeResult<T> {
    if let Some(object) = params.as_object()
        && let Some(unknown) = object.keys().find(|key| !allowed.contains(&key.as_str()))
    {
        return Err(ScodeError::new(
            ErrorCode::Parse,
            format!("unknown parameter {unknown:?}"),
        ));
    }
    serde_json::from_value(params.clone())
        .map_err(|error| ScodeError::new(ErrorCode::Parse, format!("request params: {error}")))
}

fn workspace_required(
    scope: &Scope,
    required: &str,
    request: &str,
    named: Option<&str>,
) -> ScodeError {
    ScodeError::new(
        ErrorCode::Permission,
        format!(
            "scope {scope} needs workspaceId {required}, the {request} names {}",
            named.unwrap_or("none")
        ),
    )
}

fn validate_workspace_id(workspace_id: Option<&str>) -> ScodeResult<()> {
    match workspace_id {
        Some(id) if !scope::valid_workspace_id(id) => Err(ScodeError::new(
            ErrorCode::Parse,
            format!("workspaceId must be 1..={MAX_WORKSPACE_ID_BYTES} plain bytes"),
        )),
        _ => Ok(()),
    }
}

fn package_digest(package: &scode_ext::receipt::Package) -> String {
    let mut hasher = Sha256::new();
    hasher.update(package.signed_bytes());
    format!("sha256:{:x}", hasher.finalize())
}

fn validate_id(id: &str) -> ScodeResult<()> {
    let valid = !id.is_empty()
        && id.len() <= MAX_ID_BYTES
        && !id.starts_with('.')
        && id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'-'));
    if valid {
        Ok(())
    } else {
        Err(ScodeError::new(
            ErrorCode::Parse,
            format!("invalid extension id {id:?}"),
        ))
    }
}

fn errno_name(error: &std::io::Error) -> String {
    match error.raw_os_error() {
        Some(1) => "EPERM".to_owned(),
        Some(13) => "EACCES".to_owned(),
        Some(code) => format!("os error {code}"),
        None => error.to_string(),
    }
}

/// Builds the verifier of an argv: `--allow-unsigned` switches to [`NoVerifier`] and warns.
#[must_use]
pub fn verifier_from_args(args: &[std::ffi::OsString]) -> PackageVerifier {
    if args.iter().any(|arg| arg == "--allow-unsigned") {
        eprintln!(
            "scode-ext-host: --allow-unsigned: accepting unsigned packages (NoVerifier); tests and local development only"
        );
        PackageVerifier::AllowUnsigned
    } else {
        PackageVerifier::Ed25519
    }
}

/// `--limits <json>` out of the argv: the wasmtime budgets of every instance. `E_PARSE` on a
/// malformed object, `E_PARSE` from `Limits::validate` on a zero budget or an over-large cap.
pub fn limits_from_args(args: &[std::ffi::OsString]) -> ScodeResult<Option<Limits>> {
    let mut iter = args.iter();
    while let Some(arg) = iter.next() {
        if arg == "--limits" {
            let json = iter
                .next()
                .ok_or_else(|| ScodeError::new(ErrorCode::Parse, "--limits needs a json object"))?;
            let dto: LimitsDto = serde_json::from_str(
                json.to_str()
                    .ok_or_else(|| ScodeError::new(ErrorCode::Parse, "--limits is not UTF-8"))?,
            )
            .map_err(|error| ScodeError::new(ErrorCode::Parse, format!("--limits: {error}")))?;
            let limits = Limits::from(dto);
            limits.validate()?;
            return Ok(Some(limits));
        }
    }
    Ok(None)
}

/// Whether argv carries `--sandbox` (enables the `selftest` op).
#[must_use]
pub fn sandboxed(args: &[std::ffi::OsString]) -> bool {
    args.iter().any(|arg| arg == "--sandbox")
}

#[allow(dead_code)]
fn _assert_send(service: HostService) -> impl Send + 'static {
    service
}
