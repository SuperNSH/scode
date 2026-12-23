//! The `scode-ipc/v1` operations of the agents panel over one open workspace.
//!
//! | op | params | result |
//! |---|---|---|
//! | `open` | `{ root, agent: { command, args, env? }, trusted, autoApprove? }` | `{ receipt }` |
//! | `catalog` | `{ agent: { command, args, env? }, trusted, root? }` (`{"custom":"catalog"}`; `trusted` must be `true`, else `E_PERMISSION` before any spawn) | `{ name?, protocolVersion, agentCapabilities, configOptions, models, agents?, commands?, ms }` |
//! | `prompt` | `{ text }` (`{"custom":"prompt"}`) | `{ status, turn, events, next?, request?, stopReason?, usage? }` |
//! | `permission` | `{ turn, requestId, optionId }` (`{"custom":"permission"}`) | same shape as `prompt` |
//! | `answer` | `{ turn, requestId, value }` (`{"custom":"answer"}`) | same shape as `prompt` |
//! | `events` | `{ cursor }` (`{"custom":"events"}`) | `{ turn, events, next? }` |
//! | `cancel` | `{}` | `{ status, turn, events, next? }` |
//! | `status` | `{}` | `{ open, root, agent, turns, receipts, agentsAlive, threads }` |
//! | `close` | `{}` | `{ ok: true }` |
//!
//! `status` is one of `awaiting_permission`, `awaiting_input`, `done`, `cancelled`, `error`.
//! Events are paged: ≤ [`EVENTS_PER_REPLY`] per reply, ≤ [`REPLY_BUDGET`] bytes, each text
//! ≤ [`MAX_EVENT_TEXT`] and each `data` ≤ [`crate::turn::MAX_EVENT_DATA`]; `next` is the cursor to pass to
//! `events`. An event that alone exceeds the budget is delivered truncated (`truncated: true`)
//! so the cursor always advances.
//!
//! Concurrency: the host crate on this branch exposes only the synchronous `child::run`
//! loop, so ops are serialised on the loop thread and every blocking wait happens on the
//! **one worker thread spawned at `open`** (joined at `close`): `prompt`/`permission`/`answer`
//! park on a condvar until the turn's next interruption or its end, with no deadline of their
//! own (the host supervisor's per-request deadline is the bound). When `child::run_concurrent`
//! lands, `cancel` already wakes a pending waiter with `E_CANCELLED`.

use rustix::event::{PollFlags, poll};
use std::collections::VecDeque;
use std::os::fd::AsFd;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::sync::mpsc::{Receiver, Sender};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::thread::JoinHandle;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use rustix::process::Pid;
use scode_proto::{ErrorCode, ScodeError, ScodeResult};
use scode_service::child::{Answer, Dispatch};
use scode_service::ipc::{Op, Request};
use serde_json::{Value, json};

use crate::catalog;
use crate::receipts::{Receipt, Receipts};
use crate::turn::{
    self, AgentSpec, Event, INTERRUPT_INPUT, INTERRUPT_PERMISSION, Interrupt, MAX_EVENTS_PER_TURN,
    TurnDriver, TurnEnd, TurnFlags, TurnOutcome, TurnSink, TurnSummary, kill_group, run_turn, wake,
    wake_pair,
};

/// Events per reply.
pub const EVENTS_PER_REPLY: usize = 200;
/// Serialized result budget per reply (the frame header caps at 64 KiB).
pub const REPLY_BUDGET: usize = 56 * 1024;
/// Longest prompt.
pub const MAX_PROMPT: usize = 256 * 1024;
/// How often a blocked op re-checks whether the host closed the socket.
pub const PEER_TICK: Duration = Duration::from_millis(50);
/// Bound on waiting for the worker to settle after `cancel` / `close`.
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

    const fn settled(self) -> bool {
        matches!(self, Self::Done | Self::Cancelled | Self::Error)
    }
}

#[derive(Clone, Debug, Default)]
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
    epoch: u64,
    delivered: u64,
}

/// State shared between the service loop and the worker thread of one open panel.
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
        }
    }

    fn lock(&self) -> MutexGuard<'_, TurnState> {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Waits for `predicate`, re-checking `abort` every [`PEER_TICK`]; `None` when aborted.
    fn wait_until(
        &self,
        abort: &dyn Fn() -> bool,
        predicate: impl Fn(&TurnState) -> bool,
    ) -> Option<TurnState> {
        let mut state = self.lock();
        while !predicate(&state) {
            if abort() {
                return None;
            }
            let (guard, _) = self
                .cv
                .wait_timeout(state, PEER_TICK)
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            state = guard;
        }
        Some(state.clone())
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
        self.log
            .alive
            .store(true, std::sync::atomic::Ordering::Release);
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
    base_env: Vec<(String, String)>,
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
}

/// The agents panel service (`Dispatch`); cloneable so `main` can shut it down on EOF.
#[derive(Clone)]
pub struct AcpService {
    shared: Arc<Mutex<Shared>>,
    peer: Arc<Option<UnixStream>>,
}

impl AcpService {
    /// Service with nothing open; the agent base environment is read from the service's own
    /// environment (`PATH`, `HOME`, `TMPDIR`, `LANG`, `USER`). A dup of fd 1 is kept to
    /// notice a host disconnect while an op is blocked on a turn.
    #[must_use]
    pub fn new() -> Self {
        let peer = std::io::stdout()
            .as_fd()
            .try_clone_to_owned()
            .ok()
            .map(UnixStream::from);
        Self::with_peer(peer)
    }

    /// [`Self::new`] with an explicit peer socket (`None` never aborts).
    #[must_use]
    pub fn with_peer(peer: Option<UnixStream>) -> Self {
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
            })),
            peer: Arc::new(peer),
        }
    }

    /// Whether the host closed its side of the socket (EOF pending on fd 1).
    #[must_use]
    pub fn peer_closed(&self) -> bool {
        let Some(peer) = self.peer.as_ref() else {
            return false;
        };
        let mut fds = [rustix::event::PollFd::new(
            peer,
            PollFlags::IN | PollFlags::RDHUP | PollFlags::HUP,
        )];
        let timeout: rustix::time::Timespec = Duration::ZERO.try_into().unwrap();
        match poll(&mut fds, Some(&timeout)) {
            Ok(0) => false,
            Ok(_) => {
                let revents = fds[0].revents();
                revents.contains(PollFlags::RDHUP) || revents.contains(PollFlags::HUP)
            }
            Err(_) => true,
        }
    }

    /// Kills any agent (`SIGKILL`, no grace), stops the worker and forgets the panel. Called
    /// by `main` after the socket reached EOF so the process exits within milliseconds.
    pub fn shutdown(&self) {
        let mut shared = self.lock();
        if let Some(mut session) = shared.session.take() {
            session
                .log
                .flags
                .shutdown
                .store(true, std::sync::atomic::Ordering::Release);
            session
                .log
                .flags
                .cancelled
                .store(true, std::sync::atomic::Ordering::Release);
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
            session.log.cv.notify_all();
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
        let mut shared = self.lock();
        if let Some(mut old) = shared.session.take() {
            stop_session(&mut old);
        }
        let log = Arc::new(TurnLog::new());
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
            base_env: shared.base_env.clone(),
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
        let (root, base_env) = {
            let shared = self.lock();
            match &shared.session {
                Some(session) => (session.root.clone(), session.base_env.clone()),
                None => (PathBuf::from("/"), shared.base_env.clone()),
            }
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
        let catalog = catalog::probe(&spec, &root, &base_env, catalog::CATALOG_DEADLINE)?;
        serde_json::to_value(catalog).map_err(internal)
    }

    fn prompt(&self, params: &Value) -> ScodeResult<Value> {
        let text = string(params.get("text"), "text")?;
        if text.len() > MAX_PROMPT {
            return Err(parse(format!("prompt longer than {MAX_PROMPT} bytes")));
        }
        let (log, sender) = {
            let mut shared = self.lock();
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
            session
                .log
                .flags
                .cancelled
                .store(false, std::sync::atomic::Ordering::Release);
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
            let sender = session
                .jobs
                .clone()
                .ok_or_else(|| parse("worker is gone"))?;
            (Arc::clone(&session.log), sender)
        };
        sender
            .send(Job::Prompt { text })
            .map_err(|_| parse("worker is gone"))?;
        log.cv.notify_all();
        let Some(_) = log.wait_until(&|| self.peer_closed(), |state| {
            state
                .status
                .is_some_and(|s| !matches!(s, TurnStatus::Running))
        }) else {
            return self.aborted(&log);
        };
        self.reply(&log, None)
    }

    fn permission(&self, params: &Value) -> ScodeResult<Value> {
        let turn = u64_param(params, "turn")?;
        let request_id = string(params.get("requestId"), "requestId")?;
        let option_id = string(params.get("optionId"), "optionId")?;
        let (log, epoch) = self.handshake(turn, |state| {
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
        {
            let mut state = log.lock();
            state.decision = Some((request_id.clone(), option_id));
        }
        self.resume(log, epoch, &request_id)
    }

    fn answer(&self, params: &Value) -> ScodeResult<Value> {
        let turn = u64_param(params, "turn")?;
        let request_id = string(params.get("requestId"), "requestId")?;
        let value = params
            .get("value")
            .cloned()
            .ok_or_else(|| parse("answer needs a value"))?;
        let (log, epoch) = self.handshake(turn, |state| {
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
        {
            let mut state = log.lock();
            state.answer = Some((request_id.clone(), value));
        }
        self.resume(log, epoch, &request_id)
    }

    fn handshake(
        &self,
        turn: u64,
        check: impl FnOnce(&TurnState) -> ScodeResult<()>,
    ) -> ScodeResult<(Arc<TurnLog>, u64)> {
        let shared = self.lock();
        let session = shared
            .session
            .as_ref()
            .ok_or_else(|| parse("no workspace is open"))?;
        let log = Arc::clone(&session.log);
        drop(shared);
        let state = log.lock();
        if state.turn != turn {
            return Err(parse(format!(
                "turn {turn} is not the current turn {}",
                state.turn
            )));
        }
        check(&state)?;
        let epoch = state.epoch;
        drop(state);
        Ok((log, epoch))
    }

    fn resume(&self, log: Arc<TurnLog>, epoch: u64, request_id: &str) -> ScodeResult<Value> {
        log.wake_worker();
        let Some(_) = log.wait_until(&|| self.peer_closed(), |state| {
            state.epoch > epoch
                && !matches!(state.status, Some(TurnStatus::Running) | None)
                && !state
                    .interrupt
                    .as_ref()
                    .is_some_and(|i| i.request_id().matches_param(request_id))
        }) else {
            return self.aborted(&log);
        };
        self.reply(&log, None)
    }

    /// The host went away mid-turn: cancel, kill, and answer so the loop reaches EOF.
    fn aborted(&self, log: &TurnLog) -> ScodeResult<Value> {
        log.flags
            .cancelled
            .store(true, std::sync::atomic::Ordering::Release);
        if let Some(pgid) = *log
            .pgid
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
        {
            turn::interrupt_group(pgid);
            kill_group(pgid);
        }
        log.wake_worker();
        Ok(
            json!({ "status": "cancelled", "reason": "host disconnected", "turn": log.lock().turn, "events": [] }),
        )
    }

    fn events(&self, params: &Value) -> ScodeResult<Value> {
        let cursor = match params.get("cursor") {
            None | Some(Value::Null) => 0,
            Some(value) => value
                .as_u64()
                .ok_or_else(|| parse("cursor must be a non-negative integer"))?,
        };
        let log = {
            let shared = self.lock();
            let session = shared
                .session
                .as_ref()
                .ok_or_else(|| parse("no workspace is open"))?;
            Arc::clone(&session.log)
        };
        let state = log.lock().clone();
        let (events, next) = page(&state, Some(cursor));
        Ok(json!({ "turn": state.turn, "events": events, "next": next, "dropped": state.dropped }))
    }

    fn cancel(&self) -> ScodeResult<Value> {
        let (log, pgid) = {
            let shared = self.lock();
            let session = shared
                .session
                .as_ref()
                .ok_or_else(|| parse("no workspace is open"))?;
            let pgid = *session
                .log
                .pgid
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            (Arc::clone(&session.log), pgid)
        };
        let started = Instant::now();
        let in_progress = {
            let state = log.lock();
            state.status.is_some_and(|s| s.in_progress())
        };
        if in_progress {
            log.flags
                .cancelled
                .store(true, std::sync::atomic::Ordering::Release);
            if let Some(pgid) = pgid {
                turn::interrupt_group(pgid);
            }
            log.cv.notify_all();
            let _ = log.wait_until(&|| false, |state| {
                state.status.is_some_and(|s| s.settled()) || started.elapsed() >= SETTLE
            });
        }
        let state = log.lock().clone();
        let (events, next) = page(&state, None);
        let mut reply = json!({
            "status": state.status.map(TurnStatus::as_str).unwrap_or("idle"),
            "turn": state.turn,
            "events": events,
            "ms": started.elapsed().as_millis(),
        });
        if let Some(next) = next {
            reply["next"] = json!(next);
        }
        Ok(reply)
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
                "agentsAlive": usize::from(session.log.alive.load(std::sync::atomic::Ordering::Acquire)),
                "threads": threads(),
            })),
        }
    }

    fn close(&self) -> ScodeResult<Value> {
        let mut shared = self.lock();
        if let Some(mut session) = shared.session.take() {
            stop_session(&mut session);
        }
        shared.receipts.clear();
        Ok(json!({ "ok": true }))
    }

    fn reply(&self, log: &TurnLog, cursor: Option<u64>) -> ScodeResult<Value> {
        let mut state = log.lock();
        let status = state.status.unwrap_or(TurnStatus::Idle);
        if status == TurnStatus::Error
            && let Some(Err(error)) = &state.outcome
        {
            return Err(error.clone());
        }
        let from = cursor.unwrap_or(state.delivered);
        let (events, next) = page(&state, Some(from));
        if cursor.is_none() {
            state.delivered = events.last().map_or(from, |e| e.seq + 1);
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
        Ok(reply)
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
                "prompt" => self.prompt(params),
                "permission" => self.permission(params),
                "answer" => self.answer(params),
                "events" => self.events(params),
                other => Err(parse(format!("unknown operation {other}"))),
            },
            other => Err(parse(format!("unsupported operation {other:?}"))),
        };
        Ok(Answer::from(result?))
    }
}

impl TurnLog {
    fn wake_worker(&self) {
        if let Ok(writer) = self.wake_writer.lock()
            && let Some(writer) = writer.as_ref()
        {
            wake(writer);
        }
        self.cv.notify_all();
    }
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
        if log
            .flags
            .shutdown
            .load(std::sync::atomic::Ordering::Acquire)
        {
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
        log.alive.store(false, std::sync::atomic::Ordering::Release);
        if let Ok(mut pgid) = log.pgid.lock() {
            *pgid = None;
        }
        let cancelled = log
            .flags
            .cancelled
            .load(std::sync::atomic::Ordering::Acquire);
        let mut state = log.lock();
        state.interrupt = None;
        state.decision = None;
        state.answer = None;
        match outcome {
            TurnOutcome::Done(summary) => {
                state.status = Some(TurnStatus::Done);
                state.stop_reason = match &summary.end {
                    TurnEnd::Done { stop_reason } => Some(stop_reason.clone()),
                    TurnEnd::Cancelled => None,
                };
                state.usage = summary.usage.clone();
                state.outcome = Some(Ok(summary.clone()));
                if let Some(session) = &summary.session_id {
                    *log.prev_session
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(session.clone());
                }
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
        log.cv.notify_all();
    }
    let _ = done.send(());
}

fn stop_session(session: &mut Session) {
    session
        .log
        .flags
        .shutdown
        .store(true, std::sync::atomic::Ordering::Release);
    session
        .log
        .flags
        .cancelled
        .store(true, std::sync::atomic::Ordering::Release);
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
    session.log.cv.notify_all();
    let _ = session.done.recv_timeout(SETTLE);
    if let Some(worker) = session.worker.take() {
        let _ = worker.join();
    }
    if let Some(pgid) = *session
        .log
        .pgid
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
    {
        kill_group(pgid);
    }
}

fn page(state: &TurnState, cursor: Option<u64>) -> (Vec<Event>, Option<u64>) {
    let from = cursor.unwrap_or(0);
    let mut events = Vec::new();
    let mut bytes = 0usize;
    let mut next = None;
    for event in state.events.iter().filter(|e| e.seq >= from) {
        let mut event = event.clone();
        let mut size = event.text.len() + event.data.to_string().len() + 64;
        if events.len() >= EVENTS_PER_REPLY || bytes + size > REPLY_BUDGET {
            if !events.is_empty() {
                next = Some(event.seq);
                break;
            }
            event = fit_to_budget(&event);
            size = event.text.len() + event.data.to_string().len() + 64;
        }
        bytes += size;
        events.push(event);
    }
    (events, next)
}

/// Delivers an event that alone exceeds [`REPLY_BUDGET`] truncated to it: the text at the
/// char-boundary floor of what fits, the payload replaced by its size when still too large.
fn fit_to_budget(event: &Event) -> Event {
    let data_len = event.data.to_string().len();
    let room = REPLY_BUDGET.saturating_sub(data_len + 128);
    let (text, text_cut) = turn::cut_text(&event.text, room);
    let mut fitted = Event {
        text,
        data: event.data.clone(),
        ..event.clone()
    };
    let mut data_cut = false;
    if fitted.text.len() + event.data.to_string().len() + 64 > REPLY_BUDGET {
        fitted.data = json!({ "truncated": true, "bytes": data_len });
        data_cut = true;
    }
    if text_cut || data_cut {
        if let Value::Object(map) = &mut fitted.data {
            map.insert("truncated".into(), Value::Bool(true));
        } else {
            fitted.data = json!({ "truncated": true, "value": fitted.data });
        }
    }
    fitted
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
