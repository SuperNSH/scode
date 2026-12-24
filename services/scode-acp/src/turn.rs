//! Turn runtime: the pure handshake/permission state machine ([`TurnDriver`]) and the
//! per-turn process lifecycle ([`AgentProcess`], [`run_turn`]).
//!
//! **0 warm agents.** Every turn spawns the agent CLI in its own process group
//! (`process_group(0)`), runs `initialize` → `session/new` (or `session/load` of the previous
//! session id when the agent advertised it) → `session/prompt`, and kills the process group
//! when the turn ends, is cancelled, or the service is closed: `SIGINT` to the pgid, up to
//! [`KILL_GRACE`], then `SIGKILL`. There is no pool and no parked process.
//!
//! **No self-sandbox (recorded decision).** This service `exec`s a user-chosen agent CLI that
//! needs the network, the home directory and the workspace; seccomp/Landlock filters are
//! inherited across `exec`, so the viewer sandbox (`docs/ARCHITECTURE-EXTENSIONS.md` §6.3)
//! cannot apply. Containment is the host supervisor's process group, per-request deadline and
//! sticky quarantine, plus the agent's own process group killed here. `LinuxSandbox` is never
//! called in this crate.
//!
//! Adapted from Lane `ext/core/src/acp.rs` (`run_acp_protocol`, `HandshakePhase`) and
//! `ext/core/src/acp_process.rs` (per-turn spawn, stderr drainer, `cancel_turn`), Apache-2.0.

use std::collections::VecDeque;
use std::io::{self, Read};
use std::os::unix::net::UnixStream;
use std::os::unix::process::{CommandExt, ExitStatusExt};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStderr, ChildStdin, ChildStdout, Command, ExitStatus, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use rustix::event::{PollFd, PollFlags, poll};
use rustix::io::read;
use rustix::process::{Pid, Signal, kill_process_group};
use scode_proto::{ErrorCode, ScodeError};
use serde::Serialize;
use serde_json::{Value, json};

use crate::permission::{self, Decision, Question, Verdict};
use crate::wire::{
    self, ClientRequest, ElicitRequest, Id, Incoming, InitializeResult, MAX_LINE, OPEN_SESSION,
    PermissionRequest, PromptResult, SessionUpdate, ThinkStreamFilter, ToolCallUpdate,
    elicit_response, result_line,
};

/// Grace between `SIGINT` to the agent's pgid and `SIGKILL`.
pub const KILL_GRACE: Duration = Duration::from_millis(2_000);
/// Handshake (`initialize` + `session/*`) deadline.
pub const HANDSHAKE_DEADLINE: Duration = Duration::from_secs(10);
/// Longest text of one event.
pub const MAX_EVENT_TEXT: usize = 16 * 1024;
/// Longest serialised `Event.data` after bounding (each string inside is cut to
/// [`MAX_EVENT_TEXT`]); above it the payload is replaced by `{truncated: true, bytes}`.
pub const MAX_EVENT_DATA: usize = 32 * 1024;
/// Events kept per turn (oldest dropped, counted in `dropped`).
pub const MAX_EVENTS_PER_TURN: usize = 2_000;
/// Stderr lines kept for error messages.
pub const STDERR_TAIL: usize = 20;
/// Longest stderr tail quoted in an error message (the whole message must stay under the
/// 4 KiB the service protocol carries).
pub const MAX_ERROR_TAIL: usize = 2 * 1024;
/// Longest agent-supplied error text quoted in an error message.
pub const MAX_AGENT_ERROR: usize = 1024;
/// How often a blocked read re-checks the cancel/shutdown flags.
pub const TICK: Duration = Duration::from_millis(100);
/// Longest wait for room in the agent's stdin before the turn fails: an agent that stopped
/// reading its stdin must not pin the worker (and so `close`).
pub const STDIN_STALL: Duration = Duration::from_secs(15);
/// Largest single write to the agent's stdin: a blocking pipe write of at most `PIPE_BUF`
/// bytes never blocks once `poll` reported room.
const PIPE_CHUNK: usize = 4096;

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

// SPDX-License-Identifier: Apache-2.0
// Adapted from Lane (references/lane, Apache-2.0): ext/core/src/acp_process.rs (lifecycle)

/// The agent CLI to exec.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AgentSpec {
    /// Executable.
    pub command: String,
    /// Arguments.
    pub args: Vec<String>,
    /// Environment on top of the base (`PATH`, `HOME`, `TMPDIR`).
    pub env: Vec<(String, String)>,
}

impl AgentSpec {
    /// Env of the agent: `base` then `env`.
    #[must_use]
    pub fn env(&self, base: &[(String, String)]) -> Vec<(String, String)> {
        let mut env = base.to_vec();
        env.extend(self.env.iter().cloned());
        env
    }
}

/// A live agent process group.
pub struct AgentProcess {
    child: Child,
    stdin: Option<ChildStdin>,
    pgid: Pid,
}

impl AgentProcess {
    /// Spawns the CLI in `cwd`, in its own process group, with a cleared environment plus
    /// `base_env` and `spec.env`. stdin/stdout/stderr are pipes.
    pub fn spawn(
        spec: &AgentSpec,
        cwd: &Path,
        base_env: &[(String, String)],
    ) -> io::Result<(Self, ChildStdout, ChildStderr)> {
        let mut command = Command::new(&spec.command);
        command
            .args(&spec.args)
            .current_dir(cwd)
            .env_clear()
            .envs(spec.env(base_env))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .process_group(0);
        let mut child = command.spawn()?;
        let stdin = child
            .stdin
            .take()
            .ok_or_else(|| io::Error::other("agent stdin"))?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| io::Error::other("agent stdout"))?;
        let stderr = child
            .stderr
            .take()
            .ok_or_else(|| io::Error::other("agent stderr"))?;
        let pgid =
            Pid::from_raw(child.id() as i32).ok_or_else(|| io::Error::other("agent pgid"))?;
        Ok((
            Self {
                child,
                stdin: Some(stdin),
                pgid,
            },
            stdout,
            stderr,
        ))
    }

    /// Process group id (== pid).
    #[must_use]
    pub const fn pgid(&self) -> Pid {
        self.pgid
    }

    /// `SIGINT` to the whole group (safe from any thread).
    pub fn interrupt(&self) {
        let _ = kill_process_group(self.pgid, Signal::INT);
    }

    /// `SIGKILL` to the whole group.
    pub fn kill(&self) {
        let _ = kill_process_group(self.pgid, Signal::KILL);
    }

    /// Writes one line to the agent's stdin (blocking; for lines that cannot fill the pipe).
    pub fn write(&mut self, line: &str) -> io::Result<()> {
        let stdin = self
            .stdin
            .as_mut()
            .ok_or_else(|| io::Error::other("agent stdin is closed"))?;
        wire::write_line(stdin, line)
    }

    /// Writes one line to the agent's stdin without ever blocking: waits for room in [`TICK`]
    /// slices, re-checking `abort`; `Interrupted` when `abort` is set, `TimedOut` after
    /// [`STDIN_STALL`] without room.
    pub fn write_checked(&mut self, line: &str, abort: &AtomicBool) -> io::Result<()> {
        use std::io::Write;
        let stdin = self
            .stdin
            .as_mut()
            .ok_or_else(|| io::Error::other("agent stdin is closed"))?;
        let deadline = Instant::now() + STDIN_STALL;
        let mut rest = line.as_bytes();
        while !rest.is_empty() {
            if abort.load(Ordering::Acquire) {
                return Err(io::Error::new(io::ErrorKind::Interrupted, "turn cancelled"));
            }
            if Instant::now() >= deadline {
                return Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    "agent stdin stalled: the agent stopped reading",
                ));
            }
            let (ready, revents) = {
                let mut fds = [PollFd::new(&*stdin, PollFlags::OUT)];
                let ready = poll(&mut fds, Some(&timespec(TICK)?)).map_err(io::Error::from)?;
                (ready, fds[0].revents())
            };
            let dead = revents.intersects(PollFlags::ERR | PollFlags::HUP);
            if ready == 0 || dead {
                if dead {
                    // why: let the write below report EPIPE instead of spinning on a dead pipe
                    return match stdin.write(&rest[..rest.len().min(PIPE_CHUNK)]) {
                        Ok(0) => Err(io::Error::new(io::ErrorKind::WriteZero, "agent stdin")),
                        Ok(_) => Err(io::Error::other("agent stdin closed")),
                        Err(error) => Err(error),
                    };
                }
                continue;
            }
            match stdin.write(&rest[..rest.len().min(PIPE_CHUNK)]) {
                Ok(0) => return Err(io::Error::new(io::ErrorKind::WriteZero, "agent stdin")),
                Ok(n) => rest = &rest[n..],
                Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
                Err(error) => return Err(error),
            }
        }
        stdin.flush()
    }

    /// Closes the agent's stdin (the agent sees EOF).
    pub fn close_stdin(&mut self) {
        self.stdin = None;
    }

    /// `SIGINT`s the group, waits up to `grace` for a voluntary exit, then `SIGKILL`s the
    /// group and waits. Returns the exit status (which may be a signal).
    pub fn terminate(&mut self, grace: Duration) -> io::Result<ExitStatus> {
        self.interrupt();
        let deadline = Instant::now() + grace;
        if let Ok(pidfd) =
            rustix::process::pidfd_open(self.pgid, rustix::process::PidfdFlags::empty())
        {
            let mut fds = [PollFd::new(&pidfd, PollFlags::IN)];
            while let Ok(0) = poll(
                &mut fds,
                Some(&timespec(
                    deadline.saturating_duration_since(Instant::now()),
                )?),
            ) {
                if Instant::now() >= deadline {
                    break;
                }
            }
        } else {
            while let Ok(None) = self.child.try_wait() {
                if Instant::now() >= deadline {
                    break;
                }
                std::thread::sleep(Duration::from_millis(10));
            }
        }
        match self.child.try_wait()? {
            Some(status) => {
                self.kill();
                Ok(status)
            }
            None => {
                self.kill();
                self.child.wait()
            }
        }
    }
}

impl Drop for AgentProcess {
    fn drop(&mut self) {
        self.kill();
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// Reads newline-delimited lines with a deadline (poll + read on the raw fd; no thread).
/// An optional wake socket is polled alongside: a byte on it makes the call return
/// `TimedOut` early so the caller can re-check shared state.
pub struct LineReader {
    fd: ChildStdout,
    wake: Option<UnixStream>,
    buf: Vec<u8>,
    pos: usize,
}

impl LineReader {
    /// Wraps the agent's stdout; `wake` is the read end of the wake socket.
    pub fn new(fd: ChildStdout, wake: Option<UnixStream>) -> Self {
        Self {
            fd,
            wake,
            buf: Vec::new(),
            pos: 0,
        }
    }

    /// Next line without the newline. `Ok(None)` on EOF, `TimedOut` at `deadline` or when
    /// the wake socket was written to, `InvalidData` for a line longer than [`MAX_LINE`].
    pub fn read_line(&mut self, deadline: Instant) -> io::Result<Option<String>> {
        loop {
            if let Some(index) = self.buf[self.pos..].iter().position(|&b| b == b'\n') {
                let end = self.pos + index;
                let line = String::from_utf8_lossy(&self.buf[self.pos..end]).into_owned();
                self.pos = end + 1;
                if self.pos > 64 * 1024 {
                    self.buf.drain(..self.pos);
                    self.pos = 0;
                }
                return Ok(Some(line));
            }
            if self.buf.len() - self.pos > MAX_LINE {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "agent line too long",
                ));
            }
            let now = Instant::now();
            if now >= deadline {
                return Err(timed_out());
            }
            let timeout: rustix::time::Timespec = (deadline - now)
                .min(TICK)
                .try_into()
                .map_err(|_| io::Error::other("timespec"))?;
            let mut fds = vec![PollFd::new(&self.fd, PollFlags::IN)];
            if let Some(wake) = &self.wake {
                fds.push(PollFd::new(wake, PollFlags::IN));
            }
            let ready = poll(&mut fds, Some(&timeout)).map_err(io::Error::from)?;
            if ready == 0 {
                if Instant::now() >= deadline {
                    return Err(timed_out());
                }
                continue;
            }
            if let Some(wake) = &self.wake
                && fds[1].revents().contains(PollFlags::IN)
            {
                let mut byte = [0u8; 64];
                while rustix::io::read(wake, &mut byte).is_ok_and(|n| n > 0) {}
                return Err(timed_out());
            }
            if !fds[0].revents().contains(PollFlags::IN) {
                let mut chunk = [0u8; 8];
                if let Ok(0) = read(&self.fd, &mut chunk) {
                    return Ok(None);
                }
            }
            let mut chunk = [0u8; 8 * 1024];
            let n = read(&self.fd, &mut chunk).map_err(io::Error::from)?;
            if n == 0 {
                if self.pos < self.buf.len() {
                    let line = String::from_utf8_lossy(&self.buf[self.pos..]).into_owned();
                    self.buf.clear();
                    self.pos = 0;
                    return Ok(Some(line));
                }
                return Ok(None);
            }
            self.buf.extend_from_slice(&chunk[..n]);
        }
    }
}

fn timespec(duration: Duration) -> io::Result<rustix::time::Timespec> {
    duration
        .try_into()
        .map_err(|_| io::Error::other("timespec"))
}

fn timed_out() -> io::Error {
    io::Error::new(io::ErrorKind::TimedOut, "deadline")
}

/// Drains the agent's stderr into a bounded, redacted tail; exits within [`TICK`] of `stop`
/// or at EOF.
pub fn spawn_stderr_drainer(
    stderr: ChildStderr,
    stop: Arc<AtomicBool>,
) -> Arc<Mutex<VecDeque<String>>> {
    let tail = Arc::new(Mutex::new(VecDeque::with_capacity(STDERR_TAIL)));
    let sink = Arc::clone(&tail);
    std::thread::Builder::new()
        .name("acp-stderr".into())
        .spawn(move || {
            let mut reader = stderr;
            let mut buf = [0u8; 4096];
            let mut pending = String::new();
            loop {
                if stop.load(Ordering::Acquire) {
                    return;
                }
                let mut fds = [PollFd::new(&reader, PollFlags::IN)];
                let timeout: rustix::time::Timespec = TICK.try_into().unwrap();
                match poll(&mut fds, Some(&timeout)) {
                    Ok(0) => continue,
                    Ok(_) => {}
                    Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
                    Err(_) => return,
                }
                let n = match reader.read(&mut buf) {
                    Ok(0) => return,
                    Ok(n) => n,
                    Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
                    Err(_) => return,
                };
                pending.push_str(&String::from_utf8_lossy(&buf[..n]));
                while let Some(i) = pending.find('\n') {
                    let line: String = pending.drain(..=i).collect();
                    push_tail(&sink, &line);
                }
                if pending.len() > MAX_LINE {
                    push_tail(&sink, &pending);
                    pending.clear();
                }
            }
        })
        .expect("spawn stderr drainer");
    tail
}

fn push_tail(tail: &Mutex<VecDeque<String>>, line: &str) {
    let mut tail = lock(tail);
    if tail.len() >= STDERR_TAIL {
        tail.pop_front();
    }
    tail.push_back(wire::redact_secrets(line.trim_end()));
}

/// Joined, redacted stderr tail.
#[must_use]
pub fn stderr_tail(tail: &Mutex<VecDeque<String>>) -> String {
    lock(tail).iter().cloned().collect::<Vec<_>>().join(" | ")
}

fn redacted_error(error: &Value) -> String {
    cut_text(
        &match error.get("message").and_then(Value::as_str) {
            Some(message) => wire::redact_secrets(message),
            None => wire::redact_secrets(&error.to_string()),
        },
        MAX_AGENT_ERROR,
    )
    .0
}

// SPDX-License-Identifier: Apache-2.0
// Adapted from Lane (references/lane, Apache-2.0): ext/core/src/acp.rs (HandshakePhase)

/// One thing that happened in a turn, as delivered to the host.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Event {
    /// Sequence number, monotonic across the panel (paging cursor).
    pub seq: u64,
    /// `agent_message`, `tool_call`, `tool_call_update`, `plan`, `usage`, `question`, `permission`.
    pub kind: &'static str,
    /// Text (`agent_message`, `plan`), ≤ [`MAX_EVENT_TEXT`].
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub text: String,
    /// Structured payload.
    #[serde(default, skip_serializing_if = "Value::is_null")]
    pub data: Value,
}

/// Why a turn stopped.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum TurnEnd {
    /// The agent answered `session/prompt`.
    Done {
        /// `end_turn`, `max_tokens`, …
        stop_reason: String,
    },
    /// Cancelled by the host or killed.
    Cancelled,
}

/// An open agent request waiting for the host.
#[derive(Clone, Debug, PartialEq)]
pub enum Interrupt {
    /// `session/request_permission` the screen passed to the user.
    Permission {
        /// JSON-RPC id to answer.
        request_id: Id,
        /// What the agent asked for.
        request: Box<PermissionRequest>,
        /// Why the screen asked instead of deciding.
        reason: String,
        /// The agent sent no `options`: ids are synthesised and the legacy reply shape is used.
        legacy: bool,
    },
    /// `elicitation/create`.
    Question {
        /// JSON-RPC id to answer.
        request_id: Id,
        /// Typed form, or an approval form (`fields` empty, `approval` true).
        question: Question,
        /// `true` for Codex-style approval forms (`accept` / `decline` / `cancel`).
        approval: bool,
        /// Schema the answer is validated against (`None` for approvals).
        schema: Option<Value>,
    },
}

impl Interrupt {
    /// The JSON-RPC id being waited on.
    #[must_use]
    pub const fn request_id(&self) -> &Id {
        match self {
            Self::Permission { request_id, .. } | Self::Question { request_id, .. } => request_id,
        }
    }

    /// [`INTERRUPT_PERMISSION`] or [`INTERRUPT_INPUT`].
    #[must_use]
    pub const fn kind(&self) -> &'static str {
        match self {
            Self::Permission { .. } => INTERRUPT_PERMISSION,
            Self::Question { .. } => INTERRUPT_INPUT,
        }
    }

    /// Wire shape for `prompt` / `permission` / `answer` replies and `permission` events.
    #[must_use]
    pub fn to_json(&self) -> Value {
        match self {
            Self::Permission {
                request_id,
                request,
                reason,
                legacy,
            } => {
                let options: Vec<Value> = if *legacy {
                    vec![
                        json!({ "optionId": "allow_once", "name": "Allow once", "kind": "allow_once" }),
                        json!({ "optionId": "reject_once", "name": "Reject", "kind": "reject_once" }),
                    ]
                } else {
                    request
                        .options
                        .iter()
                        .map(|o| json!({ "optionId": o.option_id, "name": o.name, "kind": o.kind }))
                        .collect()
                };
                let raw_input = request
                    .raw_input()
                    .map(|raw| bound_data(&wire::redact_value(raw)).0);
                json!({
                    "requestId": request_id.wire(),
                    "tool": request.tool_name(),
                    "kind": request.tool_kind(),
                    "title": request.tool_call.as_ref().and_then(|t| t.title.as_deref()).map(|t| cut_text(&wire::redact_secrets(t), MAX_EVENT_TEXT).0),
                    "target": request.target(),
                    "targets": request.targets(),
                    "options": options,
                    "reason": reason,
                    "rawInput": raw_input,
                    "diff": raw_input.as_ref().map(diff_of),
                })
            }
            Self::Question {
                request_id,
                question,
                approval,
                ..
            } => json!({
                "requestId": request_id.wire(),
                "title": question.title,
                "fields": question.fields,
                "approval": approval,
            }),
        }
    }
}

/// Result of feeding one frame.
#[derive(Debug, PartialEq)]
pub enum Progress {
    /// Keep reading.
    Running,
    /// The host must answer before the turn continues.
    Interrupted(Box<Interrupt>),
    /// The agent ended the turn.
    Finished(TurnEnd),
}

/// Protocol violations and lifecycle failures of one turn.
#[derive(Debug)]
pub enum TurnError {
    /// Malformed or unexpected agent output (`E_PARSE`).
    Parse(String),
    /// Killed, cancelled, exited (`E_CANCELLED`).
    Cancelled(String),
    /// A wall-clock deadline elapsed (`E_TIMEOUT`): the agent handshake deadline.
    Timeout(String),
}

impl From<TurnError> for ScodeError {
    fn from(error: TurnError) -> Self {
        match error {
            TurnError::Parse(message) => Self::new(ErrorCode::Parse, message),
            TurnError::Cancelled(message) => Self::new(ErrorCode::Cancelled, message),
            TurnError::Timeout(message) => Self::new(ErrorCode::Timeout, message),
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
enum Phase {
    Initializing,
    OpeningSession,
    Prompting,
    Finished,
}

/// Pure state machine of one turn: no I/O, fed [`Incoming`] frames, producing lines to write,
/// events and interruptions.
pub struct TurnDriver {
    phase: Phase,
    root: String,
    roots: Vec<PathBuf>,
    prompt_text: String,
    prev_session: Option<String>,
    can_load: bool,
    retried_without_load: bool,
    loading: bool,
    load_fallback: Option<String>,
    auto_approve: bool,
    out: VecDeque<String>,
    interrupt: Option<Interrupt>,
    queued: VecDeque<Interrupt>,
    end: Option<TurnEnd>,
    events: Vec<Event>,
    think: ThinkStreamFilter,
    session_id: Option<String>,
    agent_name: Option<String>,
    config_options: Option<Value>,
    models: Option<Value>,
    commands: Option<Value>,
    usage: Option<Value>,
}

impl TurnDriver {
    /// A turn in `root` for `prompt_text`; `prev_session` is resumed only when the agent
    /// advertises `session/load`.
    pub fn new(
        root: &Path,
        prev_session: Option<String>,
        auto_approve: bool,
        prompt_text: &str,
    ) -> Self {
        Self {
            phase: Phase::Initializing,
            root: root.to_string_lossy().into_owned(),
            roots: vec![root.to_path_buf()],
            prompt_text: prompt_text.to_owned(),
            prev_session,
            can_load: false,
            retried_without_load: false,
            loading: false,
            load_fallback: None,
            auto_approve,
            out: VecDeque::new(),
            interrupt: None,
            queued: VecDeque::new(),
            end: None,
            events: Vec::new(),
            think: ThinkStreamFilter::default(),
            session_id: None,
            agent_name: None,
            config_options: None,
            models: None,
            commands: None,
            usage: None,
        }
    }

    /// Session of this turn (for the next `session/load`).
    #[must_use]
    pub fn session_id(&self) -> Option<&str> {
        self.session_id.as_deref()
    }

    /// Agent name from `initialize`.
    #[must_use]
    pub fn agent_name(&self) -> Option<&str> {
        self.agent_name.as_deref()
    }

    /// `configOptions` of `session/new`.
    #[must_use]
    pub const fn config_options(&self) -> Option<&Value> {
        self.config_options.as_ref()
    }

    /// Legacy `models` of `session/new`.
    #[must_use]
    pub const fn models(&self) -> Option<&Value> {
        self.models.as_ref()
    }

    /// `available_commands_update` payload, if one arrived.
    #[must_use]
    pub const fn commands(&self) -> Option<&Value> {
        self.commands.as_ref()
    }

    /// Last `usage_update`.
    #[must_use]
    pub const fn usage(&self) -> Option<&Value> {
        self.usage.as_ref()
    }

    /// How the turn ended, once it did.
    #[must_use]
    pub const fn end(&self) -> Option<&TurnEnd> {
        self.end.as_ref()
    }

    /// Why a refused or malformed `session/load` was followed by a `session/new`, once it was.
    #[must_use]
    pub fn load_fallback(&self) -> Option<&str> {
        self.load_fallback.as_deref()
    }

    /// Whether a session was opened (handshake complete).
    #[must_use]
    pub const fn has_session(&self) -> bool {
        self.session_id.is_some()
    }

    /// The request waiting for the host, if any.
    #[must_use]
    pub const fn open_interrupt(&self) -> Option<&Interrupt> {
        self.interrupt.as_ref()
    }

    /// Emits `initialize`.
    pub fn start(&mut self) {
        self.out
            .push_back(ClientRequest::initialize().to_line(wire::INITIALIZE));
    }

    /// Lines to write to the agent's stdin, drained.
    pub fn take_out(&mut self) -> Vec<String> {
        self.out.drain(..).collect()
    }

    /// Events produced since the last call.
    pub fn take_events(&mut self) -> Vec<Event> {
        std::mem::take(&mut self.events)
    }

    /// Feeds one frame. Unknown requests are answered `-32601` and unknown notifications
    /// ignored in every phase of a live turn.
    pub fn on_frame(&mut self, frame: Incoming) -> Result<Progress, TurnError> {
        if self.phase == Phase::Finished {
            return Err(TurnError::Parse("frame after the turn ended".into()));
        }
        match &frame {
            Incoming::UnknownRequest(id, _) => {
                self.out.push_back(wire::method_not_found_line(id));
                return Ok(Progress::Running);
            }
            Incoming::UnknownNotification(_) => return Ok(Progress::Running),
            _ => {}
        }
        match (&self.phase, frame) {
            (Phase::Initializing, Incoming::Reply(id, result)) if id == init_id() => {
                let value = ok_result(result)?;
                let init: InitializeResult =
                    wire::parse_type(&value, "initialize result").map_err(TurnError::Parse)?;
                if init.protocol_version != 1 {
                    return Err(TurnError::Parse(format!(
                        "unsupported protocol version {}",
                        init.protocol_version
                    )));
                }
                self.can_load = init.agent_capabilities.can_load();
                self.agent_name = init.agent_info.map(|info| info.name);
                self.phase = Phase::OpeningSession;
                self.open_session();
                Ok(Progress::Running)
            }
            (Phase::OpeningSession, Incoming::Reply(id, result))
                if id == Id::Number(OPEN_SESSION as i64) =>
            {
                self.on_session(result)
            }
            (Phase::Prompting, frame) => self.on_prompting(frame),
            (Phase::OpeningSession, Incoming::Update(update)) => {
                self.absorb(update);
                Ok(Progress::Running)
            }
            (_, frame) => Err(TurnError::Parse(format!(
                "frame out of handshake order: {}",
                describe(&frame)
            ))),
        }
    }

    fn open_session(&mut self) {
        let request = match &self.prev_session {
            Some(session) if self.can_load && !self.retried_without_load => {
                self.loading = true;
                ClientRequest::load(session, &self.root)
            }
            _ => ClientRequest::open(&self.root),
        };
        self.out.push_back(request.to_line(OPEN_SESSION));
    }

    /// The reply to `session/new` or `session/load`. A load that the agent refuses or answers
    /// in a shape that does not parse is retried once as `session/new`.
    fn on_session(&mut self, result: Result<Value, Value>) -> Result<Progress, TurnError> {
        let retry = self.loading && self.can_load && !self.retried_without_load;
        let session = match result {
            Ok(value) => match self.parse_session(&value) {
                Ok(session) => Some(session),
                Err(message) if retry => {
                    self.retry_without_load(&message);
                    None
                }
                Err(message) => return Err(TurnError::Parse(message)),
            },
            Err(error) if retry => {
                self.retry_without_load(&redacted_error(&error));
                None
            }
            Err(error) => {
                return Err(TurnError::Parse(format!(
                    "agent refused the session: {}",
                    redacted_error(&error)
                )));
            }
        };
        let Some((session_id, config_options, models)) = session else {
            return Ok(Progress::Running);
        };
        self.session_id = Some(session_id);
        self.config_options = config_options;
        self.models = models;
        self.phase = Phase::Prompting;
        let request = ClientRequest::prompt(
            self.session_id.as_deref().unwrap_or_default(),
            &self.prompt_text,
        );
        self.out.push_back(request.to_line(wire::FIRST_PROMPT));
        Ok(Progress::Running)
    }

    /// `(session_id, config_options, models)` of a session reply; a load without a session id
    /// keeps the requested one.
    fn parse_session(
        &self,
        value: &Value,
    ) -> Result<(String, Option<Value>, Option<Value>), String> {
        if self.loading {
            let loaded: wire::Loaded = wire::parse_type(value, "session/load result")?;
            let session_id = loaded
                .session_id
                .filter(|id| !id.is_empty())
                .or_else(|| self.prev_session.clone())
                .ok_or_else(|| "agent returned no session id".to_owned())?;
            return Ok((session_id, loaded.config_options, loaded.models));
        }
        let opened: wire::Opened = wire::parse_type(value, "session result")?;
        if opened.session_id.is_empty() {
            return Err("agent returned an empty session id".to_owned());
        }
        Ok((opened.session_id, opened.config_options, opened.models))
    }

    fn retry_without_load(&mut self, reason: &str) {
        self.loading = false;
        self.retried_without_load = true;
        self.load_fallback = Some(reason.to_owned());
        self.open_session();
    }

    fn absorb(&mut self, update: SessionUpdate) {
        if let SessionUpdate::AvailableCommandsUpdate(value) = update {
            self.commands = Some(value);
        }
    }

    fn on_prompting(&mut self, frame: Incoming) -> Result<Progress, TurnError> {
        match frame {
            Incoming::Reply(id, result) if id == Id::Number(wire::FIRST_PROMPT as i64) => {
                if self.interrupt.is_some() {
                    return Err(TurnError::Parse(
                        "agent ended the prompt with a request still open".into(),
                    ));
                }
                let value = ok_result(result)?;
                let prompt: PromptResult =
                    wire::parse_type(&value, "prompt result").map_err(TurnError::Parse)?;
                let visible = self.think.flush();
                if !visible.is_empty() {
                    self.emit("agent_message", visible, None);
                }
                let end = TurnEnd::Done {
                    stop_reason: prompt.stop_reason,
                };
                self.end = Some(end.clone());
                self.phase = Phase::Finished;
                Ok(Progress::Finished(end))
            }
            Incoming::Reply(id, _) => Err(TurnError::Parse(format!("unexpected reply id {id}"))),
            Incoming::Update(update) => {
                self.on_update(update);
                Ok(Progress::Running)
            }
            Incoming::Permission(id, request) => self.on_permission(id, request),
            Incoming::Question(id, request) => self.on_question(id, request),
            Incoming::UnknownRequest(..) | Incoming::UnknownNotification(_) => {
                Ok(Progress::Running)
            }
        }
    }

    fn on_update(&mut self, update: SessionUpdate) {
        match update {
            SessionUpdate::AgentMessageChunk { content } => {
                let (visible, thought) =
                    self.think.push(content.text.as_deref().unwrap_or_default());
                if !visible.is_empty() {
                    self.emit("agent_message", visible, None);
                }
                if !thought.is_empty() {
                    self.emit("agent_message", thought, Some(json!({ "thought": true })));
                }
            }
            SessionUpdate::AgentThoughtChunk { content } => {
                self.emit(
                    "agent_message",
                    content.text.unwrap_or_default(),
                    Some(json!({ "thought": true })),
                );
            }
            SessionUpdate::ToolCall(update) => {
                self.emit("tool_call", String::new(), Some(tool_json(&update)));
            }
            SessionUpdate::ToolCallUpdate(update) => {
                self.emit("tool_call_update", String::new(), Some(tool_json(&update)));
            }
            SessionUpdate::PlanUpdate(value) | SessionUpdate::Plan(value) => {
                self.emit("plan", String::new(), Some(value));
            }
            SessionUpdate::UsageUpdate(value) => {
                let (bounded, _) = bound_data(&wire::redact_value(&value));
                self.usage = Some(bounded.clone());
                self.emit("usage", String::new(), Some(bounded));
            }
            SessionUpdate::AvailableCommandsUpdate(value) => {
                let (bounded, _) = bound_data(&wire::redact_value(&value));
                self.commands = Some(bounded);
            }
            SessionUpdate::Other(_) => {}
        }
    }

    fn on_permission(&mut self, id: Id, request: PermissionRequest) -> Result<Progress, TurnError> {
        if let Some(session) = request.session_id.as_deref()
            && Some(session) != self.session_id.as_deref()
        {
            return Err(TurnError::Parse(
                "permission request for another session".into(),
            ));
        }
        let targets = request.targets();
        let (decision, reason) = permission::evaluate(
            request.tool_name(),
            request.tool_kind(),
            &targets,
            request.raw_input(),
            self.auto_approve,
            &self.roots,
        );
        let wire_request = Interrupt::Permission {
            request_id: id.clone(),
            request: Box::new(request.clone()),
            reason: reason.clone(),
            legacy: false,
        }
        .to_json();
        match decision {
            Decision::Allow => {
                let option = request
                    .option_of_kind("allow_once")
                    .or_else(|| request.option_of_kind("allow_always"))
                    .or_else(|| request.options.first().map(|o| o.option_id.as_str()));
                let reply = match option {
                    Some(option) => result_line(&id, &PermissionRequest::selected(option)),
                    None => legacy_outcome_line(&id, "allow_once"),
                };
                self.out.push_back(reply);
                self.emit(
                    "permission",
                    String::new(),
                    Some(json!({ "decision": "allow", "reason": reason, "request": wire_request })),
                );
                Ok(Progress::Running)
            }
            Decision::Deny => {
                let reject = request
                    .option_of_kind("reject_once")
                    .or_else(|| request.option_of_kind("reject_always"));
                let reply = match reject {
                    Some(reject) => result_line(&id, &PermissionRequest::selected(reject)),
                    None if request.options.is_empty() => legacy_outcome_line(&id, "cancelled"),
                    None => result_line(&id, &PermissionRequest::cancelled()),
                };
                self.out.push_back(reply);
                self.emit(
                    "permission",
                    String::new(),
                    Some(json!({ "decision": "deny", "reason": reason, "request": wire_request })),
                );
                Ok(Progress::Running)
            }
            Decision::Ask => {
                let interrupt = Interrupt::Permission {
                    request_id: id,
                    request: Box::new(request),
                    reason,
                    legacy: false,
                }
                .with_legacy_options();
                self.ask(interrupt)
            }
        }
    }

    fn on_question(&mut self, id: Id, request: ElicitRequest) -> Result<Progress, TurnError> {
        let approval = !request.mode.as_deref().is_none_or(|m| m == "form");
        let title = request.message.clone();
        if approval {
            if self.auto_approve {
                self.out
                    .push_back(elicit_line(&id, "accept", Some(json!({}))));
                self.emit(
                    "question",
                    String::new(),
                    Some(json!({ "approval": true, "auto": true, "title": title })),
                );
                return Ok(Progress::Running);
            }
            let interrupt = Interrupt::Question {
                request_id: id,
                question: Question {
                    title,
                    fields: Vec::new(),
                },
                approval: true,
                schema: None,
            };
            return self.ask(interrupt);
        }
        let schema = request.requested_schema.clone().unwrap_or(Value::Null);
        let Some(question) = permission::question_from_schema(&title, &schema) else {
            self.out.push_back(elicit_line(&id, "decline", None));
            self.emit(
                "question",
                String::new(),
                Some(json!({ "declined": true, "title": title })),
            );
            return Ok(Progress::Running);
        };
        let interrupt = Interrupt::Question {
            request_id: id,
            question,
            approval: false,
            schema: Some(schema),
        };
        self.ask(interrupt)
    }

    /// Opens `interrupt` for the host, or queues it behind the open one (agents may ask again
    /// before the first request is answered).
    fn ask(&mut self, interrupt: Interrupt) -> Result<Progress, TurnError> {
        if self.interrupt.is_some() {
            self.queued.push_back(interrupt);
            return Ok(Progress::Running);
        }
        Ok(self.open(interrupt))
    }

    /// Announces and opens the next request.
    fn open(&mut self, interrupt: Interrupt) -> Progress {
        if interrupt.kind() == INTERRUPT_PERMISSION {
            self.emit(
                "permission",
                String::new(),
                Some(json!({ "decision": "ask", "request": interrupt.to_json() })),
            );
        } else {
            self.emit("question", String::new(), Some(interrupt.to_json()));
        }
        self.interrupt = Some(interrupt.clone());
        Progress::Interrupted(Box::new(interrupt))
    }

    /// Closes the answered request; the next queued one opens in its place.
    fn answered(&mut self) -> Progress {
        self.interrupt = None;
        match self.queued.pop_front() {
            Some(next) => self.open(next),
            None => Progress::Running,
        }
    }

    /// Host answered a permission request with one of the agent's option ids.
    pub fn decide(&mut self, request_id: &Id, option_id: &str) -> Result<Progress, TurnError> {
        let Some(Interrupt::Permission {
            request_id: open,
            request,
            legacy,
            ..
        }) = &self.interrupt
        else {
            return Err(TurnError::Cancelled("no permission request is open".into()));
        };
        if open != request_id {
            return Err(TurnError::Cancelled(
                "permission request is no longer open".into(),
            ));
        }
        let known = if *legacy {
            matches!(option_id, "allow_once" | "reject_once")
        } else {
            request.options.iter().any(|o| o.option_id == option_id)
        };
        if !known {
            return Err(TurnError::Parse(format!("unknown optionId {option_id}")));
        }
        let kind = request
            .options
            .iter()
            .find(|o| o.option_id == option_id)
            .and_then(|o| o.kind.clone());
        let verdict = match permission::verdict_of(option_id, kind.as_deref()) {
            Verdict::Allow => "allow",
            Verdict::Deny => "deny",
        };
        let reply = if *legacy {
            legacy_outcome_line(open, option_id)
        } else {
            result_line(open, &PermissionRequest::selected(option_id))
        };
        self.out.push_back(reply);
        self.emit(
            "permission",
            String::new(),
            Some(json!({ "decision": verdict, "optionId": option_id, "requestId": open.wire() })),
        );
        Ok(self.answered())
    }

    /// Host answered an elicitation: a string action (`accept` only for approvals) or the
    /// answer object for a typed form (validated against the schema).
    pub fn answer(&mut self, request_id: &Id, value: &Value) -> Result<Progress, TurnError> {
        let Some(Interrupt::Question {
            request_id: open,
            question,
            approval,
            schema,
            ..
        }) = &self.interrupt
        else {
            return Err(TurnError::Cancelled("no question is open".into()));
        };
        if open != request_id {
            return Err(TurnError::Cancelled("question is no longer open".into()));
        }
        let (action, content) = match value {
            Value::String(action) => match action.as_str() {
                "decline" | "cancel" => (action.as_str(), None),
                "accept" if *approval => ("accept", Some(json!({}))),
                _ => {
                    return Err(TurnError::Parse(
                        "answer must be an object or \"decline\"/\"cancel\"".into(),
                    ));
                }
            },
            object if !*approval => {
                let schema = schema.clone().unwrap_or(Value::Null);
                permission::validate_answer(question, &schema, object).map_err(TurnError::Parse)?;
                ("accept", Some(object.clone()))
            }
            _ => {
                return Err(TurnError::Parse(
                    "approval forms are answered with \"accept\"/\"decline\"/\"cancel\"".into(),
                ));
            }
        };
        self.out.push_back(elicit_line(open, action, content));
        self.emit(
            "question",
            String::new(),
            Some(json!({ "action": action, "requestId": open.wire() })),
        );
        Ok(self.answered())
    }

    /// Marks the turn cancelled (no reply will be written).
    pub fn cancel(&mut self) {
        self.queued.clear();
        self.interrupt = None;
        self.end = Some(TurnEnd::Cancelled);
        self.phase = Phase::Finished;
    }

    fn emit(&mut self, kind: &'static str, text: String, data: Option<Value>) {
        let (text, text_cut) = cut_text(&wire::redact_secrets(&text), MAX_EVENT_TEXT);
        let mut data = wire::redact_value(&data.unwrap_or(Value::Null));
        let (bounded, data_cut) = bound_data(&data);
        if text_cut || data_cut {
            data = mark_truncated(bounded);
        }
        self.events.push(Event {
            seq: 0,
            kind,
            text,
            data,
        });
    }
}

/// Cuts `text` at the largest char boundary `<= max` and appends `…`; `true` when cut.
#[must_use]
pub fn cut_text(text: &str, max: usize) -> (String, bool) {
    if text.len() <= max {
        return (text.to_owned(), false);
    }
    let mut cut = max;
    while !text.is_char_boundary(cut) {
        cut -= 1;
    }
    (format!("{}…", &text[..cut]), true)
}

fn bound_strings(value: &Value, cut: &mut bool) -> Value {
    match value {
        Value::String(text) => {
            let (bounded, was_cut) = cut_text(text, MAX_EVENT_TEXT);
            *cut |= was_cut;
            Value::String(bounded)
        }
        Value::Array(items) => {
            Value::Array(items.iter().map(|item| bound_strings(item, cut)).collect())
        }
        Value::Object(map) => Value::Object(
            map.iter()
                .map(|(key, item)| (key.clone(), bound_strings(item, cut)))
                .collect(),
        ),
        other => other.clone(),
    }
}

/// Cuts every string of `data` to [`MAX_EVENT_TEXT`]; still above [`MAX_EVENT_DATA`] the
/// payload is replaced by its size. `true` when anything was cut or replaced.
#[must_use]
pub fn bound_data(data: &Value) -> (Value, bool) {
    let mut cut = false;
    let out = bound_strings(data, &mut cut);
    if out.to_string().len() > MAX_EVENT_DATA {
        return (
            json!({ "truncated": true, "bytes": data.to_string().len() }),
            true,
        );
    }
    (out, cut)
}

fn mark_truncated(data: Value) -> Value {
    match data {
        Value::Object(mut map) => {
            map.insert("truncated".into(), Value::Bool(true));
            Value::Object(map)
        }
        other => json!({ "truncated": true, "value": other }),
    }
}

impl Interrupt {
    fn with_legacy_options(self) -> Self {
        match self {
            Self::Permission {
                request_id,
                request,
                reason,
                ..
            } if request.options.is_empty() => Self::Permission {
                request_id,
                request,
                reason,
                legacy: true,
            },
            other => other,
        }
    }
}

fn init_id() -> Id {
    Id::Number(wire::INITIALIZE as i64)
}

fn ok_result(result: Result<Value, Value>) -> Result<Value, TurnError> {
    result.map_err(|error| TurnError::Parse(format!("agent error: {}", redacted_error(&error))))
}

fn describe(frame: &Incoming) -> &'static str {
    match frame {
        Incoming::Reply(..) => "reply",
        Incoming::Update(_) => "session/update",
        Incoming::Permission(..) => "session/request_permission",
        Incoming::Question(..) => "elicitation/create",
        Incoming::UnknownRequest(..) => "unknown request",
        Incoming::UnknownNotification(_) => "unknown notification",
    }
}

fn legacy_outcome_line(id: &Id, option_id: &str) -> String {
    format!(
        "{}\n",
        json!({ "jsonrpc": "2.0", "id": id, "result": { "outcome": { "outcome": if option_id == "cancelled" { "cancelled" } else { "selected" }, "optionId": option_id } } })
    )
}

fn elicit_line(id: &Id, action: &str, content: Option<Value>) -> String {
    result_line(id, &elicit_response(action, content))
}

fn tool_json(update: &ToolCallUpdate) -> Value {
    json!({
        "toolCallId": update.tool_call_id,
        "name": update.name,
        "kind": update.kind,
        "status": update.status,
        "title": update.title,
        "path": update.locations.iter().find_map(|l| l.path.clone()).or(update.path.clone()),
        "locations": update.locations.iter().filter_map(|l| l.path.clone()).collect::<Vec<_>>(),
    })
}

/// `{ old, new }` of an edit's `rawInput` (`oldText`/`oldString`/`oldStr`, `newText`/`newString`
/// /`newStr`, any case, also under `rawParams`), a `patch` when the agent sends one, else null.
/// The strings are already bounded by [`bound_data`].
fn diff_of(raw_input: &Value) -> Value {
    fn side(value: &Value, names: &[&str]) -> Option<String> {
        match value {
            Value::Object(map) => map
                .iter()
                .find(|(key, value)| {
                    names.contains(&key.to_ascii_lowercase().as_str()) && value.is_string()
                })
                .and_then(|(_, value)| value.as_str().map(str::to_owned)),
            _ => None,
        }
    }
    let nested = raw_input.get("rawParams").unwrap_or(raw_input);
    let old = side(nested, &["oldtext", "oldstring", "oldstr"])
        .or_else(|| side(raw_input, &["oldtext", "oldstring", "oldstr"]));
    let new = side(nested, &["newtext", "newstring", "newstr"])
        .or_else(|| side(raw_input, &["newtext", "newstring", "newstr"]));
    if let (Some(old), Some(new)) = (old, new) {
        return json!({ "old": old, "new": new });
    }
    match raw_input.get("diff").or_else(|| raw_input.get("patch")) {
        Some(Value::String(patch)) => json!({ "patch": patch }),
        _ => Value::Null,
    }
}

/// What the turn ended with, for the host.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TurnSummary {
    /// How it ended.
    pub end: TurnEnd,
    /// Session id to resume next turn.
    pub session_id: Option<String>,
    /// Last usage update.
    pub usage: Option<Value>,
}

/// Flags shared between the service loop and the turn worker.
#[derive(Debug, Default)]
pub struct TurnFlags {
    /// Set by `cancel` / `close`: the agent is interrupted and the turn ends `cancelled`.
    pub cancelled: AtomicBool,
    /// Set by `close` / EOF: the worker stops within [`TICK`].
    pub shutdown: AtomicBool,
}

// SPDX-License-Identifier: Apache-2.0
// Adapted from Lane (references/lane, Apache-2.0): ext/core/src/acp_process.rs (spawn_acp_turn_thread)

/// Outcome of one turn as seen by the worker.
#[derive(Debug)]
pub enum TurnOutcome {
    /// The agent answered the prompt (the process group was killed).
    Done(TurnSummary),
    /// Protocol violation (the process group was killed).
    Failed(ScodeError),
    /// Cancelled or killed before completion.
    Cancelled(ScodeError),
}

/// Context the worker hands to the service after each step.
pub trait TurnSink {
    /// Events produced; the sink assigns sequence numbers.
    fn events(&mut self, events: Vec<Event>);
    /// The host must answer `interrupt`; the sink records it and wakes the loop.
    fn interrupted(&mut self, interrupt: &Interrupt);
    /// Takes the host's pending answer for `request_id`, if any.
    fn take_decision(&mut self, request_id: &Id) -> Option<std::result::Result<String, String>>;
    /// Takes the host's pending elicitation answer for `request_id`, if any.
    fn take_answer(&mut self, request_id: &Id) -> Option<std::result::Result<Value, String>>;
    /// A decision was applied and the turn is running again.
    fn resumed(&mut self);
    /// Reads the cancel/shutdown flags.
    fn flags(&self) -> &TurnFlags;
    /// The wake socket the worker polls next to the agent's stdout (taken once).
    fn take_wake(&mut self) -> Option<UnixStream>;
    /// The agent's process group was spawned.
    fn spawned(&mut self, pgid: Pid);
}

/// `Interrupt::kind` for permission requests.
pub const INTERRUPT_PERMISSION: &str = "permission";
/// `Interrupt::kind` for elicitation.
pub const INTERRUPT_INPUT: &str = "input";

/// Runs one turn to its end (prompt reply, protocol violation, exit, or cancel), killing the
/// agent's process group on every path. `decide`/`answer` are applied through `sink`.
pub fn run_turn(
    spec: &AgentSpec,
    cwd: &Path,
    base_env: &[(String, String)],
    driver: &mut TurnDriver,
    sink: &mut dyn TurnSink,
) -> TurnOutcome {
    let (mut process, stdout, stderr) = match AgentProcess::spawn(spec, cwd, base_env) {
        Ok(spawned) => spawned,
        Err(error) => {
            return TurnOutcome::Failed(ScodeError::new(
                ErrorCode::Io,
                format!("spawn {}: {error}", spec.command),
            ));
        }
    };
    sink.spawned(process.pgid());
    let stop = Arc::new(AtomicBool::new(false));
    let tail = spawn_stderr_drainer(stderr, Arc::clone(&stop));
    let mut reader = LineReader::new(stdout, sink.take_wake());
    let result = drive(&mut process, &mut reader, driver, sink);
    stop.store(true, Ordering::Release);
    let status = process.terminate(KILL_GRACE).ok();
    let tail = stderr_tail(&tail);
    match result {
        Ok(end) => TurnOutcome::Done(TurnSummary {
            end,
            session_id: driver.session_id().map(str::to_owned),
            usage: driver.usage().cloned(),
        }),
        Err(TurnError::Cancelled(message)) => {
            TurnOutcome::Cancelled(ScodeError::new(ErrorCode::Cancelled, message))
        }
        Err(TurnError::Timeout(message)) => {
            TurnOutcome::Failed(ScodeError::new(ErrorCode::Timeout, message))
        }
        Err(TurnError::Parse(message)) => TurnOutcome::Failed(ScodeError::new(
            ErrorCode::Parse,
            with_tail(&message, &tail, status.as_ref()),
        )),
    }
}

/// `SIGINT` to a process group by id (used by `cancel`/`close` from the service loop).
pub fn interrupt_group(pgid: Pid) {
    let _ = kill_process_group(pgid, Signal::INT);
}

/// `SIGKILL` to a process group by id.
pub fn kill_group(pgid: Pid) {
    let _ = kill_process_group(pgid, Signal::KILL);
}

/// Wake socket pair: the service loop writes to `writer` after queueing a decision; the
/// worker's read returns early and applies it.
pub type Wake = (UnixStream, UnixStream);

/// Creates the wake pair.
pub fn wake_pair() -> io::Result<Wake> {
    let (reader, writer) = UnixStream::pair()?;
    reader.set_nonblocking(true)?;
    Ok((reader, writer))
}

/// Wakes the worker (idempotent).
pub fn wake(writer: &UnixStream) {
    use io::Write;
    let mut writer = writer;
    let _ = writer.write_all(&[1]);
}

fn drive(
    process: &mut AgentProcess,
    reader: &mut LineReader,
    driver: &mut TurnDriver,
    sink: &mut dyn TurnSink,
) -> Result<TurnEnd, TurnError> {
    driver.start();
    flush(process, driver, sink)?;
    let handshake_deadline = Instant::now() + HANDSHAKE_DEADLINE;
    loop {
        if sink.flags().cancelled.load(Ordering::Acquire) {
            driver.cancel();
            return Err(TurnError::Cancelled("turn cancelled".into()));
        }
        if let Some(result) = pending_decision(driver, sink)
            && let Some(end) = apply(process, driver, sink, result?)?
        {
            return Ok(end);
        }
        let now = Instant::now();
        let deadline = if driver.has_session() {
            now + TICK
        } else {
            handshake_deadline.min(now + TICK)
        };
        match reader.read_line(deadline) {
            Ok(Some(line)) => {
                if line.trim().is_empty() {
                    continue;
                }
                let frame = Incoming::parse(&line).map_err(TurnError::Parse)?;
                let progress = driver.on_frame(frame)?;
                flush(process, driver, sink)?;
                match progress {
                    Progress::Running => {}
                    Progress::Interrupted(interrupt) => {
                        sink.interrupted(&interrupt);
                    }
                    Progress::Finished(end) => return Ok(end),
                }
            }
            Ok(None) => {
                let code = exit_code(process.terminate(Duration::ZERO));
                driver.cancel();
                return Err(TurnError::Cancelled(format!("agent exited {code}")));
            }
            Err(error) if error.kind() == io::ErrorKind::TimedOut => {
                if !driver.has_session() && Instant::now() >= handshake_deadline {
                    driver.cancel();
                    return Err(TurnError::Timeout("agent handshake deadline".into()));
                }
            }
            Err(error) => {
                driver.cancel();
                return Err(TurnError::Parse(format!("agent stdout: {error}")));
            }
        }
    }
}

fn flush(
    process: &mut AgentProcess,
    driver: &mut TurnDriver,
    sink: &mut dyn TurnSink,
) -> Result<(), TurnError> {
    let events = driver.take_events();
    if !events.is_empty() {
        sink.events(events);
    }
    for line in driver.take_out() {
        process
            .write_checked(&line, &sink.flags().cancelled)
            .map_err(|error| TurnError::Cancelled(format!("agent stdin: {error}")))?;
    }
    Ok(())
}

fn pending_decision(
    driver: &mut TurnDriver,
    sink: &mut dyn TurnSink,
) -> Option<Result<Progress, TurnError>> {
    let interrupt = driver.open_interrupt()?;
    let request_id = interrupt.request_id().clone();
    match interrupt {
        Interrupt::Permission { .. } => {
            sink.take_decision(&request_id).map(|result| match result {
                Ok(option_id) => driver.decide(&request_id, &option_id),
                Err(message) => Err(TurnError::Parse(message)),
            })
        }
        Interrupt::Question { .. } => sink.take_answer(&request_id).map(|result| match result {
            Ok(value) => driver.answer(&request_id, &value),
            Err(message) => Err(TurnError::Parse(message)),
        }),
    }
}

fn apply(
    process: &mut AgentProcess,
    driver: &mut TurnDriver,
    sink: &mut dyn TurnSink,
    progress: Progress,
) -> Result<Option<TurnEnd>, TurnError> {
    flush(process, driver, sink)?;
    match progress {
        Progress::Running => {
            sink.resumed();
            Ok(None)
        }
        Progress::Interrupted(next) => {
            sink.interrupted(&next);
            Ok(None)
        }
        Progress::Finished(end) => Ok(Some(end)),
    }
}

fn exit_code(status: io::Result<ExitStatus>) -> String {
    match status {
        Ok(status) => match (status.code(), status.signal()) {
            (Some(code), _) => code.to_string(),
            (None, Some(signal)) => signal.to_string(),
            _ => "unknown".to_owned(),
        },
        Err(_) => "unknown".to_owned(),
    }
}

fn with_tail(message: &str, tail: &str, status: Option<&ExitStatus>) -> String {
    let mut out = message.to_owned();
    if message.starts_with("agent exited") {
        return out;
    }
    if let Some(code) = status.and_then(ExitStatus::code) {
        out.push_str(&format!(" (agent exit {code})"));
    }
    if !tail.is_empty() {
        let (tail, _) = cut_text(tail, MAX_ERROR_TAIL);
        out.push_str(&format!(" (stderr: {tail})"));
    }
    out
}
