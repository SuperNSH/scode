//! `run_turn` and `catalog::probe` directly (no socket), with a recording sink.

use std::path::PathBuf;
use std::sync::atomic::Ordering;

use scode_acp::catalog;
use scode_acp::turn::{
    AgentSpec, Interrupt, Progress, TurnDriver, TurnEnd, TurnError, TurnFlags, TurnOutcome,
    TurnSink, run_turn,
};
use scode_acp::wire::Id;

struct Sink {
    events: Vec<scode_acp::turn::Event>,
    interrupts: Vec<Interrupt>,
    flags: TurnFlags,
    decision: Option<String>,
    wake: Option<std::os::unix::net::UnixStream>,
    _writer: std::os::unix::net::UnixStream,
}

impl TurnSink for Sink {
    fn events(&mut self, events: Vec<scode_acp::turn::Event>) {
        self.events.extend(events);
    }
    fn interrupted(&mut self, interrupt: &Interrupt) {
        self.interrupts.push(interrupt.clone());
        if let Interrupt::Permission { .. } = interrupt {
            self.decision = Some("allow".into());
        }
    }
    fn take_decision(&mut self, _request_id: &Id) -> Option<Result<String, String>> {
        self.decision.take().map(Ok)
    }
    fn take_answer(&mut self, _request_id: &Id) -> Option<Result<serde_json::Value, String>> {
        None
    }
    fn resumed(&mut self) {}
    fn flags(&self) -> &TurnFlags {
        &self.flags
    }
    fn take_wake(&mut self) -> Option<std::os::unix::net::UnixStream> {
        self.wake.take()
    }
    fn spawned(&mut self, _pgid: rustix::process::Pid) {}
}

fn sink() -> Sink {
    let (reader, writer) = scode_acp::turn::wake_pair().unwrap();
    reader.set_nonblocking(true).unwrap();
    Sink {
        events: Vec::new(),
        interrupts: Vec::new(),
        flags: TurnFlags::default(),
        decision: None,
        wake: Some(reader),
        _writer: writer,
    }
}

fn spec(args: &[&str]) -> AgentSpec {
    AgentSpec {
        command: env!("CARGO_BIN_EXE_acp-mock-agent").into(),
        args: args.iter().map(|s| (*s).to_owned()).collect(),
        env: Vec::new(),
    }
}

fn temp() -> PathBuf {
    tempfile::tempdir_in(std::env::temp_dir()).unwrap().keep()
}

#[test]
fn run_turn_completes_and_kills_the_agent() {
    let root = temp();
    let mut driver = TurnDriver::new(&root, None, false, "hi");
    let mut sink = sink();
    let outcome = run_turn(
        &spec(&[]),
        &root,
        &[("PATH".into(), "/usr/bin:/bin".into())],
        &mut driver,
        &mut sink,
    );
    let TurnOutcome::Done(summary) = outcome else {
        panic!("{outcome:?}")
    };
    assert_eq!(
        summary.end,
        TurnEnd::Done {
            stop_reason: "end_turn".into()
        }
    );
    assert!(summary.session_id.is_some());
    assert_eq!(
        sink.events
            .iter()
            .filter(|e| e.kind == "agent_message")
            .count(),
        3
    );
    assert_eq!(sink.interrupts.len(), 0);
}

#[test]
fn run_turn_asks_and_resumes_on_decision() {
    let root = temp();
    let mut driver = TurnDriver::new(&root, None, false, "hi");
    let mut sink = sink();
    let outcome = run_turn(&spec(&["--ask"]), &root, &[], &mut driver, &mut sink);
    assert!(matches!(outcome, TurnOutcome::Done(_)), "{outcome:?}");
    assert_eq!(sink.interrupts.len(), 1);
    assert!(root.join("notes.txt").exists());
}

#[test]
fn catalog_probe_direct() {
    let root = temp();
    let catalog =
        catalog::probe(&spec(&[]), &root, &[], catalog::CATALOG_DEADLINE, &|_| {}).unwrap();
    assert_eq!(catalog.name.as_deref(), Some("acp-mock-agent"));
    assert!(catalog.commands.is_some());
}

#[test]
fn catalog_probe_deadline_is_e_timeout() {
    let root = temp();
    let spec = AgentSpec {
        command: "sleep".to_owned(),
        args: vec!["30".to_owned()],
        env: Vec::new(),
    };
    let started = std::time::Instant::now();
    let error = catalog::probe(
        &spec,
        &root,
        &[],
        std::time::Duration::from_millis(300),
        &|_| {},
    )
    .expect_err("a silent agent hits the deadline");
    assert!(started.elapsed() < std::time::Duration::from_secs(5));
    assert_eq!(error.code, scode_proto::ErrorCode::Timeout, "{error:?}");
    assert!(error.message.starts_with("catalog deadline"), "{error:?}");
}

#[test]
fn cancelled_flag_ends_the_turn_as_cancelled() {
    let root = temp();
    let mut driver = TurnDriver::new(&root, None, false, "hi");
    let mut sink = sink();
    sink.flags.cancelled.store(true, Ordering::Release);
    let outcome = run_turn(&spec(&[]), &root, &[], &mut driver, &mut sink);
    assert!(matches!(outcome, TurnOutcome::Cancelled(_)), "{outcome:?}");
    assert!(matches!(
        driver.on_frame(scode_acp::wire::Incoming::Reply(
            Id::Number(3),
            Ok(serde_json::json!({ "stopReason": "end_turn" }))
        )),
        Err(TurnError::Parse(_))
    ));
    let mut driver2 = TurnDriver::new(&root, None, false, "hi");
    driver2.start();
    assert!(matches!(
        driver2.on_frame(scode_acp::wire::Incoming::Reply(
            Id::Number(9),
            Ok(serde_json::json!({}))
        )),
        Err(TurnError::Parse(_))
    ));
    let progress = driver2
        .on_frame(scode_acp::wire::Incoming::Reply(
            Id::Number(1),
            Ok(serde_json::json!({ "protocolVersion": 1 })),
        ))
        .unwrap();
    assert_eq!(progress, Progress::Running);
}
