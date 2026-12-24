//! Catalog probe: spawn → `initialize` → `session/new` → read `configOptions` / legacy
//! `models` / `agents` / commands → kill. 10 s deadline, **no disk cache, no prewarm**.
//!
//! Adapted from Lane `ext/core/src/acp_catalog.rs` (probe only; the cache, the TTL, the
//! failure cooldown and the in-flight dedupe were cut), Apache-2.0.

use rustix::process::Pid;
use std::io;
use std::os::unix::process::ExitStatusExt;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use scode_proto::{ErrorCode, ScodeError, ScodeResult};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::turn::{
    AgentProcess, AgentSpec, LineReader, spawn_stderr_drainer, stderr_tail, wake_pair,
};
use crate::wire::{self, ClientRequest, Id, Incoming, InitializeResult, OPEN_SESSION};

/// Default probe deadline.
pub const CATALOG_DEADLINE: Duration = Duration::from_secs(10);

/// What the probe learned about an agent CLI.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Catalog {
    /// `agentInfo.name`.
    pub name: Option<String>,
    /// Protocol version (1).
    pub protocol_version: u32,
    /// Raw `agentCapabilities`.
    pub agent_capabilities: Value,
    /// `configOptions` of `session/new`.
    pub config_options: Option<Value>,
    /// Legacy `models`.
    pub models: Option<Value>,
    /// Legacy `agents`.
    pub agents: Option<Value>,
    /// `available_commands_update` seen during the probe.
    pub commands: Option<Value>,
    /// Wall time of the probe, ms.
    pub ms: u128,
}

/// Probes the agent in `cwd`. Never leaves a process behind; `spawned` gets the agent's
/// process group first, so a service that exits mid-probe can still kill it.
pub fn probe(
    spec: &AgentSpec,
    cwd: &Path,
    base_env: &[(String, String)],
    deadline: Duration,
    spawned: &dyn Fn(Pid),
) -> ScodeResult<Catalog> {
    let started = Instant::now();
    let (mut process, stdout, stderr) =
        AgentProcess::spawn(spec, cwd, base_env).map_err(|error| {
            ScodeError::new(ErrorCode::Io, format!("spawn {}: {error}", spec.command))
        })?;
    spawned(process.pgid());
    let stop = Arc::new(AtomicBool::new(false));
    let tail = spawn_stderr_drainer(stderr, Arc::clone(&stop));
    let (wake, _writer) = wake_pair().map_err(ScodeError::from)?;
    let mut reader = LineReader::new(stdout, Some(wake));
    let result = run(&mut process, &mut reader, cwd, started + deadline);
    stop.store(true, Ordering::Release);
    let status = process.terminate(Duration::ZERO).ok();
    result.map_err(|error| decorate(error, &stderr_tail(&tail), status.as_ref()))
}

fn run(
    process: &mut AgentProcess,
    reader: &mut LineReader,
    cwd: &Path,
    deadline: Instant,
) -> ScodeResult<Catalog> {
    let started = Instant::now();
    process
        .write(&ClientRequest::initialize().to_line(wire::INITIALIZE))
        .map_err(|error| ScodeError::new(ErrorCode::Io, format!("agent stdin: {error}")))?;
    let init_value = expect_reply(
        process,
        reader,
        Id::Number(wire::INITIALIZE as i64),
        deadline,
        &mut None,
    )?;
    let init: InitializeResult =
        wire::parse_type(&init_value, "initialize result").map_err(parse)?;
    if init.protocol_version != 1 {
        return Err(parse(format!(
            "unsupported protocol version {}",
            init.protocol_version
        )));
    }
    process
        .write(&ClientRequest::open(&cwd.to_string_lossy()).to_line(OPEN_SESSION))
        .map_err(|error| ScodeError::new(ErrorCode::Io, format!("agent stdin: {error}")))?;
    let mut commands = None;
    let session_value = expect_reply(
        process,
        reader,
        Id::Number(OPEN_SESSION as i64),
        deadline,
        &mut commands,
    )?;
    let opened: wire::Opened = wire::parse_type(&session_value, "session result").map_err(parse)?;
    Ok(Catalog {
        name: init.agent_info.map(|info| info.name),
        protocol_version: init.protocol_version,
        agent_capabilities: init_value
            .get("agentCapabilities")
            .cloned()
            .unwrap_or(Value::Null),
        config_options: opened.config_options,
        models: opened.models,
        agents: opened.agents,
        commands,
        ms: started.elapsed().as_millis(),
    })
}

fn expect_reply(
    process: &mut AgentProcess,
    reader: &mut LineReader,
    id: Id,
    deadline: Instant,
    commands: &mut Option<Value>,
) -> ScodeResult<Value> {
    loop {
        match reader.read_line(deadline) {
            Ok(Some(line)) if line.trim().is_empty() => {}
            Ok(Some(line)) => match Incoming::parse(&line).map_err(parse)? {
                Incoming::Reply(got, Ok(value)) if got == id => return Ok(value),
                Incoming::Reply(got, Err(error)) if got == id => {
                    return Err(parse(format!(
                        "agent error: {}",
                        crate::turn::cut_text(
                            &wire::redact_secrets(error["message"].as_str().unwrap_or("unknown")),
                            crate::turn::MAX_AGENT_ERROR
                        )
                        .0
                    )));
                }
                Incoming::Update(wire::SessionUpdate::AvailableCommandsUpdate(value)) => {
                    *commands = Some(value);
                }
                Incoming::Update(_) => {}
                Incoming::UnknownRequest(id, _) => {
                    process
                        .write(&wire::method_not_found_line(&id))
                        .map_err(|error| {
                            ScodeError::new(ErrorCode::Io, format!("agent stdin: {error}"))
                        })?;
                }
                Incoming::UnknownNotification(_) => {}
                other => {
                    return Err(parse(format!(
                        "unexpected frame during the probe: {}",
                        name(&other)
                    )));
                }
            },
            Ok(None) => {
                let code = exit_code(process.terminate(Duration::ZERO));
                return Err(cancelled(format!("agent exited {code}")));
            }
            Err(error) if error.kind() == io::ErrorKind::TimedOut => {
                if Instant::now() >= deadline {
                    return Err(ScodeError::new(ErrorCode::Timeout, "catalog deadline"));
                }
            }
            Err(error) => return Err(parse(format!("agent stdout: {error}"))),
        }
    }
}

fn name(frame: &Incoming) -> &'static str {
    match frame {
        Incoming::Reply(..) => "reply",
        Incoming::Update(_) => "session/update",
        Incoming::Permission(..) => "session/request_permission",
        Incoming::Question(..) => "elicitation/create",
        Incoming::UnknownRequest(..) => "unknown request",
        Incoming::UnknownNotification(_) => "unknown notification",
    }
}

fn exit_code(status: io::Result<std::process::ExitStatus>) -> String {
    match status {
        Ok(status) => match (status.code(), status.signal()) {
            (Some(code), _) => code.to_string(),
            (None, Some(signal)) => signal.to_string(),
            _ => "unknown".to_owned(),
        },
        Err(_) => "unknown".to_owned(),
    }
}

fn parse(message: String) -> ScodeError {
    ScodeError::new(ErrorCode::Parse, message)
}

fn cancelled(message: impl Into<String>) -> ScodeError {
    ScodeError::new(ErrorCode::Cancelled, message.into())
}

fn decorate(
    error: ScodeError,
    tail: &str,
    status: Option<&std::process::ExitStatus>,
) -> ScodeError {
    if error.message.starts_with("agent exited") {
        return error;
    }
    let mut message = error.message;
    if let Some(code) = status.and_then(std::process::ExitStatus::code) {
        message.push_str(&format!(" (agent exit {code})"));
    }
    if !tail.is_empty() {
        let (tail, _) = crate::turn::cut_text(tail, crate::turn::MAX_ERROR_TAIL);
        message.push_str(&format!(" (stderr: {tail})"));
    }
    ScodeError::new(error.code, message)
}
