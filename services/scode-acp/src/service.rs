//! The `scode-ipc/v1` operations of the agents panel over one open workspace.
//!
//! | op | params | result |
//! |---|---|---|
//! | `open` | `{ root, agent: { command, args, env? }, trusted, autoApprove? }` | `{ receipt }` |
//! | `catalog` | `{ agent: { command, args, env? }, trusted, root? }` (`{"custom":"catalog"}`; `trusted` must be `true`, else `E_PERMISSION` before any spawn) | `{ name?, protocolVersion, agentCapabilities, configOptions, models, agents?, commands?, ms }` |
//! | `prompt` | `{ text }` (`{"custom":"prompt"}`) | a turn reply (below), `status: "running"` |
//! | `permission` | `{ turn, requestId, optionId }` (`{"custom":"permission"}`) | a turn reply |
//! | `answer` | `{ turn, requestId, value }` (`{"custom":"answer"}`) | a turn reply |
//! | `events` | `{ cursor? }` (`{"custom":"events"}`) | a turn reply |
//! | `cancel` | `{ gen? }` | `{ cancelled }`, answered by the service loop |
//! | `status` | `{}` | `{ open, root, agent, turns, receipts, agentsAlive, threads }` |
//! | `close` | `{}` | `{ ok: true }` |
//!
//! A turn reply is `{ status, turn, events, dropped, next?, request?, reason?, stopReason?,
//! usage?, error? }` with `status` one of `idle`, `running`, `awaiting_permission`,
//! `awaiting_input`, `done`, `cancelled`, `error`; `request` is the agent's open request,
//! `error` the `ScodeError` of an `error` turn. Events are paged: ≤ [`EVENTS_PER_REPLY`] per
//! reply and ≤ [`REPLY_BUDGET`] bytes, each text ≤ [`crate::turn::MAX_EVENT_TEXT`] and each `data` ≤
//! [`crate::turn::MAX_EVENT_DATA`]; `next` is the cursor of the first event not delivered.
//!
//! Every op answers at once. `prompt` starts the turn on the panel's worker thread and returns
//! `running` with the turn id; the host follows the turn with `events` (without `cursor`: the
//! events after the last delivered one; with `cursor: 0`: from the start of the turn).
//! `permission`/`answer` queue the host's decision and return before the worker applied it.
//! No op holds the service's worker thread, so `events` and `cancel` are always read while a
//! turn runs; `cancel` is answered by `child::run_concurrent` and fires the turn's canceller
//! (registered through the `CancelHook` for the generation of the `prompt` request): the
//! agent's process group gets `SIGINT`, the worker ends the turn (`SIGKILL` after
//! [`crate::turn::KILL_GRACE`]) and `events` reports `cancelled`. A turn runs until the agent answers, the
//! host cancels or the panel closes.
//!
//! Every agent process group (a turn's, a catalog probe's) is reported to the host the moment
//! it is spawned (`{"notice":"pgid","pgid":N}` through `child::Notices`) and retired once it
//! is gone (`pgid_clear`), so the host kills it wherever it kills the service — a `SIGKILL` of
//! the service included — and never a recycled pid after the `pgid_clear`.

use std::collections::VecDeque;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, Sender};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::thread::JoinHandle;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use rustix::process::Pid;
use scode_proto::{ErrorCode, ScodeError, ScodeResult};
use scode_service::child::{Answer, CancelHook, Dispatch, Notices, Tracked};
use scode_service::ipc::{Op, Request};
use serde_json::{Value, json};

use crate::catalog;
use crate::receipts::{Receipt, Receipts};
use crate::turn::{
    self, AgentSpec, Event, INTERRUPT_INPUT, INTERRUPT_PERMISSION, Interrupt, KILL_GRACE,
    MAX_EVENTS_PER_TURN, TurnDriver, TurnEnd, TurnFlags, TurnOutcome, TurnSink, TurnSummary,
    kill_group, run_turn, wake, wake_pair,
};

/// Events per reply.
pub const EVENTS_PER_REPLY: usize = 200;
/// Serialized result budget per reply (the result travels in the frame payload, so this only
/// bounds what the host parses at once).
pub const REPLY_BUDGET: usize = 1024 * 1024;
/// Longest prompt.
pub const MAX_PROMPT: usize = 256 * 1024;
/// Bound on waiting for the worker to settle after `close`.
pub const SETTLE: Duration = Duration::from_millis(3_000);

/// Status of the current turn as reported to the host.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TurnStatus {
    /// No turn yet.
    Idle,
    /// Agent running, no question open.
    Running,
    /// A permission request is open.
    AwaitingPermission,
    /// An elicitation is open.
    AwaitingInput,
    /// The agent answered the prompt.
    Done,
    /// Cancelled by the host.
    Cancelled,
    /// Protocol violation, exit, spawn failure.
    Error,
}

impl TurnStatus {
    /// Wire name.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Idle => "idle",
            Self::Running => "running",
            Self::AwaitingPermission => "awaiting_permission",
            Self::AwaitingInput => "awaiting_input",
            Self::Done => "done",
            Self::Cancelled => "cancelled",
            Self::Error => "error",
        }
    }

    const fn in_progress(self) -> bool {
        matches!(
            self,
            Self::Running | Self::AwaitingPermission | Self::AwaitingInput
        )
    }
}

#[derive(Default)]
struct TurnState {
    turn: u64,
    status: Option<TurnStatus>,
    interrupt: Option<Interrupt>,
    decision: Option<(String, String)>,
    answer: Option<(String, Value)>,
    outcome: Option<std::result::Result<TurnSummary, ScodeError>>,
    events: VecDeque<Event>,
    seq: u64,
    dropped: u64,
    stop_reason: Option<String>,
    usage: Option<Value>,
    delivered: u64,
    epoch: u64,
    tracked: Option<Tracked>,
}

/// State shared between the service's worker thread and the turn worker of one open panel.
pub struct TurnLog {
    /// Cancel/shutdown flags.
    pub flags: TurnFlags,
    state: Mutex<TurnState>,
    cv: Condvar,
    wake_writer: Mutex<Option<UnixStream>>,
    wake_reader: Mutex<Option<UnixStream>>,
    prev_session: Mutex<Option<String>>,
    pgid: Mutex<Option<Pid>>,
    /// Set while an agent process group is alive.
    pub alive: AtomicBool,
    /// Where the agent's process group is reported to the host (`pgid` while it lives,
    /// `pgid_clear` once it is gone), so the host kills it with the service.
    notices: Option<Notices>,
}

impl TurnLog {
    /// Fresh log.
    #[must_use]
    pub fn new() -> Self {
        Self {
            flags: TurnFlags::default(),
            state: Mutex::new(TurnState::default()),
            cv: Condvar::new(),
            wake_writer: Mutex::new(None),
            wake_reader: Mutex::new(None),
            prev_session: Mutex::new(None),
            pgid: Mutex::new(None),
            alive: AtomicBool::new(false),
            notices: None,
        }
    }

    fn lock(&self) -> MutexGuard<'_, TurnState> {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn wake_worker(&self) {
        if let Ok(writer) = self.wake_writer.lock()
            && let Some(writer) = writer.as_ref()
        {
            wake(writer);
        }
        self.cv.notify_all();
    }
}

impl Default for TurnLog {
    fn default() -> Self {
        Self::new()
    }
}

enum Job {
    Prompt { text: String },
}

struct WorkerSink {
    log: Arc<TurnLog>,
    took_wake: bool,
}

impl TurnSink for WorkerSink {
    fn events(&mut self, events: Vec<Event>) {
        let mut state = self.log.lock();
        for mut event in events {
            state.seq += 1;
            event.seq = state.seq;
            state.events.push_back(event);
            if state.events.len() > MAX_EVENTS_PER_TURN {
                state.events.pop_front();
                state.dropped += 1;
            }
        }
        state.epoch += 1;
        self.log.cv.notify_all();
    }

    fn interrupted(&mut self, interrupt: &Interrupt) {
        let mut state = self.log.lock();
        state.status = Some(if interrupt.kind() == INTERRUPT_PERMISSION {
            TurnStatus::AwaitingPermission
        } else {
            TurnStatus::AwaitingInput
        });
        state.interrupt = Some(interrupt.clone());
        state.epoch += 1;
        self.log.cv.notify_all();
    }

    fn take_decision(
        &mut self,
        request_id: &crate::wire::Id,
    ) -> Option<std::result::Result<String, String>> {
        let mut state = self.log.lock();
        if state
            .decision
            .as_ref()
            .is_some_and(|(id, _)| request_id.matches_param(id))
        {
            state.decision.take().map(|(_, option)| Ok(option))
        } else {
            None
        }
    }

    fn take_answer(
        &mut self,
        request_id: &crate::wire::Id,
    ) -> Option<std::result::Result<Value, String>> {
        let mut state = self.log.lock();
        if state
            .answer
            .as_ref()
            .is_some_and(|(id, _)| request_id.matches_param(id))
        {
            state.answer.take().map(|(_, value)| Ok(value))
        } else {
            None
        }
    }

    fn resumed(&mut self) {
        let mut state = self.log.lock();
        state.status = Some(TurnStatus::Running);
        state.interrupt = None;
        state.epoch += 1;
        self.log.cv.notify_all();
    }

    fn flags(&self) -> &TurnFlags {
        &self.log.flags
    }

    fn spawned(&mut self, pgid: Pid) {
        *self
            .log
            .pgid
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(pgid);
        self.log.alive.store(true, Ordering::Release);
        if let Some(notices) = &self.log.notices {
            notices.pgid(pgid.as_raw_pid() as u32);
        }
    }

    fn take_wake(&mut self) -> Option<UnixStream> {
        if self.took_wake {
            return None;
        }
        self.took_wake = true;
        self.log
            .wake_reader
            .lock()
            .ok()
            .and_then(|mut reader| reader.take())
    }
}

struct Session {
    root: PathBuf,
    root_text: String,
    spec: AgentSpec,
    auto_approve: bool,
    turns: u64,
    log: Arc<TurnLog>,
    jobs: Option<Sender<Job>>,
    done: Receiver<()>,
    worker: Option<JoinHandle<()>>,
}

struct Shared {
    session: Option<Session>,
    receipts: Receipts,
    base_env: Vec<(String, String)>,
    hook: Option<CancelHook>,
    /// Process groups of the catalog probes in flight (killed on EOF).
    probes: Arc<Mutex<Vec<Pid>>>,
    /// Where the agents' process groups are reported to the host.
    notices: Option<Notices>,
}

/// The agents panel service (`Dispatch`); cloneable so `main` can shut it down on EOF.
#[derive(Clone)]
pub struct AcpService {
    shared: Arc<Mutex<Shared>>,
}

impl AcpService {
    /// Service with nothing open; the agent base environment is read from the service's own
    /// environment (`PATH`, `HOME`, `TMPDIR`, `LANG`, `USER`).
    #[must_use]
    pub fn new() -> Self {
        let base_env = ["PATH", "HOME", "TMPDIR", "LANG", "USER"]
            .iter()
            .filter_map(|key| {
                std::env::var(key)
                    .ok()
                    .map(|value| ((*key).to_owned(), value))
            })
            .collect();
        Self {
            shared: Arc::new(Mutex::new(Shared {
                session: None,
                receipts: Receipts::new(),
                base_env,
                hook: None,
                probes: Arc::new(Mutex::new(Vec::new())),
                notices: None,
            })),
        }
    }

    /// Kills any agent (`SIGKILL`, no grace), stops the turn worker and forgets the panel.
    /// Called by `main` after the socket reached EOF so the process exits within milliseconds.
    pub fn shutdown(&self) {
        let mut shared = self.lock();
        for pid in std::mem::take(
            &mut *shared
                .probes
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner),
        ) {
            let _ = rustix::process::kill_process_group(pid, rustix::process::Signal::KILL);
        }
        if let Some(mut session) = shared.session.take() {
            session.log.flags.shutdown.store(true, Ordering::Release);
            session.log.flags.cancelled.store(true, Ordering::Release);
            session.log.lock().tracked = None;
            if let Some(pgid) = *session
                .log
                .pgid
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
            {
                kill_group(pgid);
            }
            session.jobs = None;
            session.log.wake_worker();
            drop(session.worker.take());
        }
        shared.receipts.clear();
    }

    fn lock(&self) -> MutexGuard<'_, Shared> {
        self.shared
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn open(&self, params: &Value) -> ScodeResult<Value> {
        let root_text = string(params.get("root"), "root")?;
        let trusted = params
            .get("trusted")
            .and_then(Value::as_bool)
            .ok_or_else(|| permission_error("workspace not trusted"))?;
        if !trusted {
            return Err(permission_error("workspace not trusted"));
        }
        let root = Path::new(&root_text);
        let mut components = root.components();
        if !root.is_absolute()
            || root_text.split('/').any(|segment| segment == "..")
            || components.next().is_none()
        {
            return Err(parse(format!(
                "root must be absolute without '..': {root_text}"
            )));
        }
        let meta =
            std::fs::metadata(root).map_err(|error| parse(format!("root {root_text}: {error}")))?;
        if !meta.is_dir() {
            return Err(parse(format!("root {root_text} is not a directory")));
        }
        let root = root
            .canonicalize()
            .map_err(|error| parse(format!("root {root_text}: {error}")))?;
        let spec = agent_spec(params.get("agent"), "agent")?;
        let auto_approve = match params.get("autoApprove") {
            None | Some(Value::Null) => false,
            Some(Value::Bool(value)) => *value,
            Some(_) => return Err(parse("autoApprove must be a boolean")),
        };
        let old = self.lock().session.take();
        if let Some(mut old) = old {
            stop_session(&mut old);
        }
        let mut shared = self.lock();
        let mut log = TurnLog::new();
        log.notices = shared.notices.clone();
        let log = Arc::new(log);
        let (reader, writer) = wake_pair().map_err(io_error)?;
        reader.set_nonblocking(true).map_err(io_error)?;
        *log.wake_reader
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(reader);
        *log.wake_writer
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(writer);
        let (sender, receiver) = std::sync::mpsc::channel();
        let (done_tx, done_rx) = std::sync::mpsc::channel();
        let worker_log = Arc::clone(&log);
        let worker_root = root.clone();
        let worker_spec = spec.clone();
        let base_env = shared.base_env.clone();
        let worker = std::thread::Builder::new()
            .name("acp-worker".into())
            .spawn(move || {
                worker_main(
                    worker_root,
                    worker_spec,
                    auto_approve,
                    base_env,
                    receiver,
                    worker_log,
                    done_tx,
                )
            })
            .map_err(io_error)?;
        let session = Session {
            root_text: root.to_string_lossy().into_owned(),
            root,
            spec,
            auto_approve,
            turns: 0,
            log,
            jobs: Some(sender),
            done: done_rx,
            worker: Some(worker),
        };
        let receipt = Receipt {
            workspace: session.root_text.clone(),
            command: session.spec.command.clone(),
            args: session.spec.args.clone(),
            at_ms: now_ms(),
        };
        shared.receipts.push(receipt.clone());
        shared.session = Some(session);
        Ok(json!({ "receipt": receipt }))
    }

    fn catalog(&self, params: &Value) -> ScodeResult<Value> {
        let spec = agent_spec(params.get("agent"), "agent")?;
        let trusted = params
            .get("trusted")
            .and_then(Value::as_bool)
            .ok_or_else(|| permission_error("workspace not trusted"))?;
        if !trusted {
            return Err(permission_error("workspace not trusted"));
        }
        let (root, base_env, probes, notices) = {
            let shared = self.lock();
            let root = match &shared.session {
                Some(session) => session.root.clone(),
                None => PathBuf::from("/"),
            };
            (
                root,
                shared.base_env.clone(),
                Arc::clone(&shared.probes),
                shared.notices.clone(),
            )
        };
        let root = match params.get("root") {
            None | Some(Value::Null) => root,
            Some(value) => {
                let text = string(Some(value), "root")?;
                Path::new(&text)
                    .canonicalize()
                    .map_err(|error| parse(format!("root {text}: {error}")))?
            }
        };
        let probed = catalog::probe(
            &spec,
            &root,
            &base_env,
            catalog::CATALOG_DEADLINE,
            &|pgid| {
                probes
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .push(pgid);
                if let Some(notices) = &notices {
                    notices.pgid(pgid.as_raw_pid() as u32);
                }
            },
        );
        // why: a group left in the list after a failed probe would be killed on EOF, by then
        // maybe as a recycled pid; the host drops it with the pgid_clear for the same reason
        for pgid in std::mem::take(
            &mut *probes
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner),
        ) {
            if let Some(notices) = &notices {
                notices.pgid_clear(pgid.as_raw_pid() as u32);
            }
        }
        serde_json::to_value(probed?).map_err(internal)
    }

    fn prompt(&self, request: &Request) -> ScodeResult<Value> {
        let text = string(request.params.get("text"), "text")?;
        if text.len() > MAX_PROMPT {
            return Err(parse(format!("prompt longer than {MAX_PROMPT} bytes")));
        }
        let (log, sender) = {
            let mut shared = self.lock();
            let hook = shared.hook.clone();
            let session = shared
                .session
                .as_mut()
                .ok_or_else(|| parse("no workspace is open"))?;
            session.turns += 1;
            let mut state = session.log.lock();
            if state.status.is_some_and(TurnStatus::in_progress) {
                return Err(ScodeError::conflict("a turn is already running"));
            }
            state.turn += 1;
            session.log.flags.cancelled.store(false, Ordering::Release);
            state.status = Some(TurnStatus::Running);
            state.interrupt = None;
            state.decision = None;
            state.answer = None;
            state.outcome = None;
            state.events.clear();
            state.dropped = 0;
            state.stop_reason = None;
            state.usage = None;
            state.delivered = 0;
            state.epoch += 1;
            state.tracked = hook.map(|hook| {
                let log = Arc::clone(&session.log);
                hook.track(request.generation, move || cancel_turn(&log))
            });
            let sender = session
                .jobs
                .clone()
                .ok_or_else(|| parse("worker is gone"))?;
            (Arc::clone(&session.log), sender)
        };
        sender
            .send(Job::Prompt { text })
            .map_err(|_| parse("worker is gone"))?;
        log.wake_worker();
        Ok(snapshot(&mut log.lock(), None))
    }

    fn permission(&self, params: &Value) -> ScodeResult<Value> {
        let turn = u64_param(params, "turn")?;
        let request_id = request_id_param(params)?;
        let option_id = string(params.get("optionId"), "optionId")?;
        let log = self.handshake(turn, |state| {
            if state.decision.is_some() {
                return Err(ScodeError::conflict("a decision is already pending"));
            }
            let interrupt = state
                .interrupt
                .as_ref()
                .filter(|i| {
                    i.kind() == INTERRUPT_PERMISSION && i.request_id().matches_param(&request_id)
                })
                .ok_or_else(|| parse("no such permission request is open"))?;
            let Interrupt::Permission {
                request, legacy, ..
            } = interrupt
            else {
                return Err(parse("no such permission request is open"));
            };
            let known = if *legacy {
                matches!(option_id.as_str(), "allow_once" | "reject_once")
            } else {
                request.options.iter().any(|o| o.option_id == option_id)
            };
            if !known {
                return Err(parse(format!("unknown optionId {option_id}")));
            }
            Ok(())
        })?;
        log.lock().decision = Some((request_id, option_id));
        log.wake_worker();
        Ok(snapshot(&mut log.lock(), None))
    }

    fn answer(&self, params: &Value) -> ScodeResult<Value> {
        let turn = u64_param(params, "turn")?;
        let request_id = request_id_param(params)?;
        let value = params
            .get("value")
            .cloned()
            .ok_or_else(|| parse("answer needs a value"))?;
        let log = self.handshake(turn, |state| {
            if state.answer.is_some() {
                return Err(ScodeError::conflict("an answer is already pending"));
            }
            let interrupt = state
                .interrupt
                .as_ref()
                .filter(|i| {
                    i.kind() == INTERRUPT_INPUT && i.request_id().matches_param(&request_id)
                })
                .ok_or_else(|| parse("no such question is open"))?;
            let Interrupt::Question {
                question,
                approval,
                schema,
                ..
            } = interrupt
            else {
                return Err(parse("no such question is open"));
            };
            match &value {
                Value::String(action) if matches!(action.as_str(), "decline" | "cancel") => Ok(()),
                Value::String(action) if action == "accept" && *approval => Ok(()),
                Value::Object(_) if !*approval => crate::permission::validate_answer(
                    question,
                    &schema.clone().unwrap_or(Value::Null),
                    &value,
                )
                .map_err(parse),
                _ => Err(parse(if *approval {
                    "approval forms are answered with \"accept\"/\"decline\"/\"cancel\""
                } else {
                    "answer must be an object or \"decline\"/\"cancel\""
                })),
            }
        })?;
        log.lock().answer = Some((request_id, value));
        log.wake_worker();
        Ok(snapshot(&mut log.lock(), None))
    }

    /// The log of the current turn, after `check` passed on its state.
    fn handshake(
        &self,
        turn: u64,
        check: impl FnOnce(&TurnState) -> ScodeResult<()>,
    ) -> ScodeResult<Arc<TurnLog>> {
        let shared = self.lock();
        let session = shared
            .session
            .as_ref()
            .ok_or_else(|| parse("no workspace is open"))?;
        let log = Arc::clone(&session.log);
        drop(shared);
        let checked = {
            let state = log.lock();
            if state.turn != turn {
                return Err(parse(format!(
                    "turn {turn} is not the current turn {}",
                    state.turn
                )));
            }
            check(&state)
        };
        checked?;
        Ok(log)
    }

    fn events(&self, params: &Value) -> ScodeResult<Value> {
        let cursor = match params.get("cursor") {
            None | Some(Value::Null) => None,
            Some(value) => Some(
                value
                    .as_u64()
                    .ok_or_else(|| parse("cursor must be a non-negative integer"))?,
            ),
        };
        let log = {
            let shared = self.lock();
            let session = shared
                .session
                .as_ref()
                .ok_or_else(|| parse("no workspace is open"))?;
            Arc::clone(&session.log)
        };
        Ok(snapshot(&mut log.lock(), cursor))
    }

    /// `cancel` as the serial loop delivers it (`child::run_concurrent` answers it itself and
    /// fires the cancellers): stops the running turn, if any; how many were fired.
    fn cancel(&self) -> ScodeResult<Value> {
        let log = {
            let shared = self.lock();
            match &shared.session {
                Some(session) if session.log.lock().status.is_some_and(|s| s.in_progress()) => {
                    Some(Arc::clone(&session.log))
                }
                _ => None,
            }
        };
        let fired = usize::from(log.is_some());
        if let Some(log) = log {
            cancel_turn(&log);
        }
        Ok(json!({ "cancelled": fired }))
    }

    fn status(&self) -> ScodeResult<Value> {
        let shared = self.lock();
        let receipts: Vec<Receipt> = shared.receipts.list().to_vec();
        match &shared.session {
            None => Ok(json!({
                "open": false, "root": Value::Null, "agent": Value::Null, "turns": 0,
                "receipts": receipts, "agentsAlive": 0, "threads": threads(),
            })),
            Some(session) => Ok(json!({
                "open": true,
                "root": session.root_text,
                "agent": { "command": session.spec.command, "args": session.spec.args, "autoApprove": session.auto_approve },
                "turns": session.turns,
                "receipts": receipts,
                "agentsAlive": usize::from(session.log.alive.load(Ordering::Acquire)),
                "threads": threads(),
            })),
        }
    }

    fn close(&self) -> ScodeResult<Value> {
        let session = self.lock().session.take();
        if let Some(mut session) = session {
            stop_session(&mut session);
        }
        self.lock().receipts.clear();
        Ok(json!({ "ok": true }))
    }
}

impl Default for AcpService {
    fn default() -> Self {
        Self::new()
    }
}

impl Dispatch for AcpService {
    fn call(&mut self, request: &Request) -> ScodeResult<Answer> {
        let params = &request.params;
        let result = match &request.op {
            Op::Open => self.open(params),
            Op::Close => self.close(),
            Op::Cancel => self.cancel(),
            Op::Status => self.status(),
            Op::Custom(name) => match name.as_str() {
                "catalog" => self.catalog(params),
                "prompt" => self.prompt(request),
                "permission" => self.permission(params),
                "answer" => self.answer(params),
                "events" => self.events(params),
                other => Err(parse(format!("unknown operation {other}"))),
            },
            other => Err(parse(format!("unsupported operation {other:?}"))),
        };
        Ok(Answer::from(result?))
    }

    fn set_cancel_hook(&mut self, hook: CancelHook) {
        self.lock().hook = Some(hook);
    }

    fn set_notices(&mut self, notices: Notices) {
        self.lock().notices = Some(notices);
    }
}

/// Stops the running turn of `log`: the worker sees the flag within [`crate::turn::TICK`], interrupts
/// the agent and ends the turn `cancelled`.
fn cancel_turn(log: &TurnLog) {
    log.flags.cancelled.store(true, Ordering::Release);
    if let Some(pgid) = *log
        .pgid
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
    {
        turn::interrupt_group(pgid);
    }
    log.wake_worker();
}

/// The turn reply: status, a page of events from `cursor` (or from the last delivered event),
/// the open request, the stop reason, the usage and the error.
fn snapshot(state: &mut TurnState, cursor: Option<u64>) -> Value {
    let status = state.status.unwrap_or(TurnStatus::Idle);
    let from = cursor.unwrap_or(state.delivered);
    let (events, next) = page(state, from);
    if cursor.is_none() {
        state.delivered = next.unwrap_or_else(|| {
            events
                .last()
                .and_then(|e| e["seq"].as_u64())
                .map_or(from, |seq| seq + 1)
        });
    }
    let mut reply = json!({
        "status": status.as_str(),
        "turn": state.turn,
        "events": events,
        "dropped": state.dropped,
    });
    if let Some(next) = next {
        reply["next"] = json!(next);
    }
    if let Some(interrupt) = &state.interrupt {
        reply["request"] = interrupt.to_json();
        reply["reason"] = json!(interrupt_title(interrupt));
    }
    if let Some(stop_reason) = &state.stop_reason {
        reply["stopReason"] = json!(stop_reason);
    }
    if let Some(usage) = &state.usage {
        reply["usage"] = usage.clone();
    }
    if status == TurnStatus::Error
        && let Some(Err(error)) = &state.outcome
    {
        reply["error"] =
            json!({ "code": error.code, "message": error.message, "detail": error.detail });
    }
    reply
}

fn worker_main(
    root: PathBuf,
    spec: AgentSpec,
    auto_approve: bool,
    base_env: Vec<(String, String)>,
    jobs: Receiver<Job>,
    log: Arc<TurnLog>,
    done: Sender<()>,
) {
    while let Ok(job) = jobs.recv() {
        if log.flags.shutdown.load(Ordering::Acquire) {
            break;
        }
        let Job::Prompt { text } = job;
        let prev = log.prev_session.lock().ok().and_then(|p| p.clone());
        let mut driver = TurnDriver::new(&root, prev, auto_approve, &text);
        let mut sink = WorkerSink {
            log: Arc::clone(&log),
            took_wake: false,
        };
        let outcome = run_turn(&spec, &root, &base_env, &mut driver, &mut sink);
        log.alive.store(false, Ordering::Release);
        if let Ok(mut pgid) = log.pgid.lock() {
            if let (Some(pgid), Some(notices)) = (*pgid, log.notices.as_ref()) {
                notices.pgid_clear(pgid.as_raw_pid() as u32);
            }
            *pgid = None;
        }
        let cancelled = log.flags.cancelled.load(Ordering::Acquire)
            || log.flags.shutdown.load(Ordering::Acquire);
        let mut state = log.lock();
        state.interrupt = None;
        state.decision = None;
        state.answer = None;
        state.tracked = None;
        match outcome {
            TurnOutcome::Done(summary) => {
                state.status = Some(TurnStatus::Done);
                state.stop_reason = match &summary.end {
                    TurnEnd::Done { stop_reason } => Some(stop_reason.clone()),
                    TurnEnd::Cancelled => None,
                };
                state.usage = summary.usage.clone();
                state.outcome = Some(Ok(summary));
            }
            TurnOutcome::Cancelled(error) => {
                state.status = Some(if cancelled {
                    TurnStatus::Cancelled
                } else {
                    TurnStatus::Error
                });
                state.outcome = Some(Err(error));
            }
            TurnOutcome::Failed(error) => {
                state.status = Some(TurnStatus::Error);
                state.outcome = Some(Err(error));
            }
        }
        state.epoch += 1;
        drop(state);
        if let Some(session) = driver.session_id()
            && let Ok(mut prev) = log.prev_session.lock()
            && prev.as_deref() != Some(session)
        {
            *prev = Some(session.to_owned());
        }
        log.cv.notify_all();
    }
    let _ = done.send(());
}

fn stop_session(session: &mut Session) {
    session.log.flags.shutdown.store(true, Ordering::Release);
    session.log.flags.cancelled.store(true, Ordering::Release);
    session.log.lock().tracked = None;
    if let Some(pgid) = *session
        .log
        .pgid
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
    {
        turn::interrupt_group(pgid);
    }
    session.jobs = None;
    session.log.wake_worker();
    // why: the worker may be stuck on the agent (an agent that ignores SIGINT and stopped
    // reading its stdin); the kill comes first and the join is bounded, so close always ends.
    let pgid = || {
        *session
            .log
            .pgid
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    };
    if session.done.recv_timeout(KILL_GRACE).is_err()
        && let Some(pgid) = pgid()
    {
        kill_group(pgid);
    }
    let _ = session.done.recv_timeout(SETTLE);
    drop(session.worker.take());
    if let Some(pgid) = pgid() {
        kill_group(pgid);
    }
}

/// Events from `from`, ≤ [`EVENTS_PER_REPLY`] and ≤ [`REPLY_BUDGET`] bytes; `next` is the
/// sequence number of the first event not delivered. Every event is bounded by construction
/// (text ≤ [`crate::turn::MAX_EVENT_TEXT`], data ≤ [`crate::turn::MAX_EVENT_DATA`]), so one always fits.
fn page(state: &TurnState, from: u64) -> (Vec<Value>, Option<u64>) {
    let mut events: Vec<Value> = Vec::new();
    let mut bytes = 0usize;
    let mut next = None;
    for event in state.events.iter().filter(|e| e.seq >= from) {
        let size = event_size(event);
        if events.len() >= EVENTS_PER_REPLY || bytes + size > REPLY_BUDGET {
            next = Some(event.seq);
            break;
        }
        bytes += size;
        events.push(serde_json::to_value(event).unwrap_or(Value::Null));
    }
    (events, next)
}

/// Serialized size of an event without serializing it twice.
fn event_size(event: &Event) -> usize {
    event.text.len() + value_size(&event.data) + 96
}

fn value_size(value: &Value) -> usize {
    match value {
        Value::Null => 4,
        Value::Bool(_) => 5,
        Value::Number(n) => n.to_string().len(),
        Value::String(text) => {
            text.len()
                + 2
                + text
                    .bytes()
                    .filter(|b| b.is_ascii_control() || *b == b'"' || *b == b'\\')
                    .count()
                    * 5
        }
        Value::Array(items) => 2 + items.iter().map(value_size).sum::<usize>(),
        Value::Object(map) => {
            2 + map
                .iter()
                .map(|(k, v)| k.len() + 3 + value_size(v))
                .sum::<usize>()
        }
    }
}

fn interrupt_title(interrupt: &Interrupt) -> String {
    match interrupt {
        Interrupt::Permission { reason, .. } => reason.clone(),
        Interrupt::Question { question, .. } => question.title.clone(),
    }
}

fn agent_spec(value: Option<&Value>, what: &str) -> ScodeResult<AgentSpec> {
    let object = value
        .and_then(Value::as_object)
        .ok_or_else(|| parse(format!("{what} must be an object {{ command, args, env }}")))?;
    let command = object
        .get("command")
        .and_then(Value::as_str)
        .filter(|c| !c.trim().is_empty())
        .ok_or_else(|| parse(format!("{what}.command must be a non-empty string")))?;
    let args = match object.get("args") {
        None | Some(Value::Null) => Vec::new(),
        Some(Value::Array(args)) => args
            .iter()
            .map(|a| {
                a.as_str()
                    .map(str::to_owned)
                    .ok_or_else(|| parse(format!("{what}.args must be strings")))
            })
            .collect::<ScodeResult<Vec<_>>>()?,
        Some(_) => return Err(parse(format!("{what}.args must be an array of strings"))),
    };
    let env = match object.get("env") {
        None | Some(Value::Null) => Vec::new(),
        Some(Value::Object(env)) => env
            .iter()
            .map(|(k, v)| {
                v.as_str()
                    .map(|v| (k.clone(), v.to_owned()))
                    .ok_or_else(|| parse(format!("{what}.env.{k} must be a string")))
            })
            .collect::<ScodeResult<Vec<_>>>()?,
        Some(_) => return Err(parse(format!("{what}.env must be an object of strings"))),
    };
    Ok(AgentSpec {
        command: command.to_owned(),
        args,
        env,
    })
}

fn string(value: Option<&Value>, what: &str) -> ScodeResult<String> {
    value
        .and_then(Value::as_str)
        .map(str::to_owned)
        .ok_or_else(|| parse(format!("{what} must be a string")))
}

/// A JSON-RPC id as the host sends it: a string, or a number for a numeric agent id.
fn request_id_param(params: &Value) -> ScodeResult<String> {
    match params.get("requestId") {
        Some(Value::String(id)) => Ok(id.clone()),
        Some(value) if value.is_number() => Ok(value.to_string()),
        _ => Err(parse("requestId must be a string or a number")),
    }
}

fn u64_param(params: &Value, what: &str) -> ScodeResult<u64> {
    params
        .get(what)
        .and_then(Value::as_u64)
        .ok_or_else(|| parse(format!("{what} must be a non-negative integer")))
}

fn threads() -> usize {
    std::fs::read_dir("/proc/self/task")
        .map(|entries| entries.count())
        .unwrap_or(0)
}

fn now_ms() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0)
}

fn parse(message: impl Into<String>) -> ScodeError {
    ScodeError::new(ErrorCode::Parse, message.into())
}

fn permission_error(message: &str) -> ScodeError {
    ScodeError::new(ErrorCode::Permission, message.to_owned())
}

fn io_error(error: std::io::Error) -> ScodeError {
    ScodeError::new(ErrorCode::Io, error.to_string())
}

fn internal(error: impl std::fmt::Display) -> ScodeError {
    ScodeError::internal(error.to_string())
}
