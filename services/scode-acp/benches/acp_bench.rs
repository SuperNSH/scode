//! divan benches of the hot paths: wire parsing, the permission screen, one mock round trip.
//! Run: `cargo bench` (p50 is the `median` column of the divan sample).

use std::path::{Path, PathBuf};

use divan::{Bencher, counter};
use scode_acp::catalog;
use scode_acp::permission::{Decision, evaluate};
use scode_acp::turn::{
    AgentSpec, Interrupt, Progress, TurnDriver, TurnEnd, TurnFlags, TurnSink, run_turn,
};
use scode_acp::wire::{Id, Incoming, MAX_LINE};
use serde_json::Value;

const UPDATE_LINE: &str = r#"{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"9d3f2e8c-1c4a-4b2e-9f7a-2f6f7e5a3b1c","update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"Hello "}}}}"#;
const PERMISSION_LINE: &str = r#"{"jsonrpc":"2.0","id":"perm-1","method":"session/request_permission","params":{"sessionId":"s","toolCall":{"toolCallId":"call_2","title":"Writing README.md","kind":"edit","status":"pending","locations":[{"path":"README.md"}]},"options":[{"optionId":"allow","name":"Allow","kind":"allow_once"},{"optionId":"reject","name":"Reject","kind":"reject_once"}]}}"#;

fn main() {
    divan::main();
}

fn temp_root() -> PathBuf {
    tempfile::tempdir_in(std::env::temp_dir())
        .expect("tempdir")
        .keep()
}

struct NoSink {
    flags: TurnFlags,
    events: usize,
}

impl TurnSink for NoSink {
    fn events(&mut self, events: Vec<scode_acp::turn::Event>) {
        self.events += events.len();
    }
    fn interrupted(&mut self, _interrupt: &Interrupt) {}
    fn take_decision(&mut self, _request_id: &Id) -> Option<Result<String, String>> {
        None
    }
    fn take_answer(&mut self, _request_id: &Id) -> Option<Result<Value, String>> {
        None
    }
    fn resumed(&mut self) {}
    fn flags(&self) -> &TurnFlags {
        &self.flags
    }
    fn take_wake(&mut self) -> Option<std::os::unix::net::UnixStream> {
        None
    }
    fn spawned(&mut self, _pgid: rustix::process::Pid) {}
}

/// 1 000 `session/update` notifications.
#[divan::bench(args = [UPDATE_LINE])]
fn wire_parse_session_update_1k(bencher: Bencher, line: &'static str) {
    assert!(MAX_LINE > line.len());
    bencher
        .counter(counter::ItemsCount::new(1000u64))
        .bench(|| {
            for _ in 0..1000 {
                assert!(matches!(Incoming::parse(line), Ok(Incoming::Update(_))));
            }
        });
}

#[divan::bench]
fn wire_parse_permission(bencher: Bencher) {
    bencher.bench(|| {
        assert!(matches!(
            Incoming::parse(PERMISSION_LINE),
            Ok(Incoming::Permission(..))
        ));
    });
}

#[divan::bench(args = [true, false])]
fn permission_evaluate(bencher: Bencher, auto: bool) {
    let roots = vec![PathBuf::from("/ws/proj")];
    bencher.bench(|| {
        assert_eq!(
            evaluate(Some("edit"), None, &["src/lib.rs"], None, auto, &roots).0,
            if auto { Decision::Allow } else { Decision::Ask }
        );
        assert_eq!(
            evaluate(Some("read_file"), None, &["../x"], None, auto, &roots).0,
            Decision::Deny
        );
    });
}

/// One full turn against the mock agent: spawn, handshake, 3 chunks, stop, kill.
#[divan::bench]
fn turn_mock_roundtrip(bencher: Bencher) {
    let root = temp_root();
    let spec = AgentSpec {
        command: env!("CARGO_BIN_EXE_acp-mock-agent").into(),
        args: Vec::new(),
        env: Vec::new(),
    };
    let base_env = vec![("PATH".to_owned(), "/usr/bin:/bin".to_owned())];
    bencher.bench(|| {
        let mut driver = TurnDriver::new(Path::new(&root), None, false, "bench");
        let mut sink = NoSink { flags: TurnFlags::default(), events: 0 };
        let outcome = run_turn(&spec, &root, &base_env, &mut driver, &mut sink);
        assert!(matches!(outcome, scode_acp::turn::TurnOutcome::Done(ref summary) if matches!(summary.end, TurnEnd::Done { .. })), "{outcome:?}");
        assert_eq!(sink.events, 4);
    });
}

/// Catalog probe: spawn, initialize, session/new, kill.
#[divan::bench]
fn catalog_probe_mock(bencher: Bencher) {
    let root = temp_root();
    let spec = AgentSpec {
        command: env!("CARGO_BIN_EXE_acp-mock-agent").into(),
        args: Vec::new(),
        env: Vec::new(),
    };
    bencher.bench(|| {
        let catalog =
            catalog::probe(&spec, &root, &[], catalog::CATALOG_DEADLINE, &|_| {}).expect("probe");
        assert_eq!(catalog.name.as_deref(), Some("acp-mock-agent"));
    });
}

/// The pure state machine over 1 000 updates.
#[divan::bench]
fn driver_on_update_1k(bencher: Bencher) {
    bencher
        .counter(counter::ItemsCount::new(1000u64))
        .bench(|| {
            let mut driver = TurnDriver::new(Path::new("/ws"), None, false, "hi");
            driver.start();
            driver
                .on_frame(Incoming::Reply(
                    Id::Number(1),
                    Ok(serde_json::json!({ "protocolVersion": 1 })),
                ))
                .unwrap();
            driver
                .on_frame(Incoming::Reply(
                    Id::Number(2),
                    Ok(serde_json::json!({ "sessionId": "s" })),
                ))
                .unwrap();
            for _ in 0..1000 {
                let update = Incoming::parse(UPDATE_LINE).ok().unwrap();
                assert_eq!(driver.on_frame(update).unwrap(), Progress::Running);
            }
            assert_eq!(driver.take_events().len(), 1000);
        });
}
