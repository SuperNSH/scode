//! `child::run` on a socketpair: dispatch panic → `E_INTERNAL` reply with the same id; EOF →
//! exit 0 promptly.

mod common;

use std::time::{Duration, Instant};

use scode_proto::{ErrorCode, ScodeError};
use scode_service::child::{self, Answer};
use scode_service::ipc::{Channel, Frame, Limits, Op, Reply, Request};

#[test]
fn dispatch_panic_is_contained_as_internal_reply() {
    let (mut host, service) = Channel::pair(Limits::default()).unwrap();
    let server = std::thread::spawn(move || {
        child::run_on(service, |request: &Request| {
            if request.op == Op::Status {
                panic!("boom on status");
            }
            Ok(Answer::from(serde_json::json!({"op": request.op})))
        })
    });
    for (id, expected_ok) in [(1u64, true), (2, false), (3, true)] {
        let op = if expected_ok { Op::Open } else { Op::Status };
        let request = Request::new(id, 0, op, serde_json::json!({}));
        host.send_frame(&Frame::json(serde_json::to_value(&request).unwrap()))
            .unwrap();
        let received = host.recv_reply().unwrap().expect("reply");
        let reply = Reply::from_header(&received.frame.header).unwrap();
        assert_eq!(reply.id(), id);
        match (&reply, expected_ok) {
            (Reply::Ok(_), true) => {}
            (Reply::Err(frame), false) => {
                assert_eq!(frame.error.code, ErrorCode::Internal);
                assert!(
                    frame
                        .error
                        .detail
                        .as_deref()
                        .unwrap_or("")
                        .contains("boom on status")
                );
            }
            other => panic!("unexpected {other:?}"),
        }
    }
    host.shutdown_write().unwrap();
    let started = Instant::now();
    assert_eq!(server.join().unwrap(), std::process::ExitCode::SUCCESS);
    assert!(
        started.elapsed() < Duration::from_millis(50),
        "exit took {:?}",
        started.elapsed()
    );
}

#[test]
fn dispatch_error_and_bad_request_are_answered_not_killed() {
    let (mut host, service) = Channel::pair(Limits::default()).unwrap();
    let server = std::thread::spawn(move || {
        child::run_on(service, |request: &Request| {
            if request.op == Op::Find {
                return Err(ScodeError::new(ErrorCode::NotFound, "nothing here"));
            }
            Ok(Answer::from(serde_json::json!({"ok": true})))
        })
    });
    let request = Request::new(7, 0, Op::Find, serde_json::json!({}));
    host.send_frame(&Frame::json(serde_json::to_value(&request).unwrap()))
        .unwrap();
    let reply = Reply::from_header(&host.recv_reply().unwrap().unwrap().frame.header).unwrap();
    assert_eq!(
        reply,
        Reply::error(
            7,
            0,
            scode_service::ipc::WireError::new(ErrorCode::NotFound, "nothing here", None)
        )
    );

    host.send_frame(&Frame::json(
        serde_json::json!({"id": 9, "gen": 0, "op": "no-such-op"}),
    ))
    .unwrap();
    let reply = Reply::from_header(&host.recv_reply().unwrap().unwrap().frame.header).unwrap();
    assert!(
        matches!(&reply, Reply::Err(frame) if frame.id == 9 && frame.error.code == ErrorCode::Parse),
        "{reply:?}"
    );

    let started = Instant::now();
    host.shutdown_write().unwrap();
    assert_eq!(server.join().unwrap(), std::process::ExitCode::SUCCESS);
    assert!(
        started.elapsed() < Duration::from_millis(50),
        "exit took {:?}",
        started.elapsed()
    );
}

#[test]
#[cfg(feature = "sandbox")]
fn sandbox_arg_parses_flag_and_policy() {
    let os = |values: &[&str]| {
        values
            .iter()
            .map(std::ffi::OsString::from)
            .collect::<Vec<_>>()
    };
    assert_eq!(child::sandbox_arg(&os(&["echo"])), None);
    assert_eq!(child::sandbox_arg(&os(&["echo", "--sandbox"])), Some(None));
    assert_eq!(
        child::sandbox_arg(&os(&["echo", "--sandbox", "echo"])),
        Some(None)
    );
    assert_eq!(
        child::sandbox_arg(&os(&["--sandbox", r#"{"deny_network":false}"#, "x"])),
        Some(Some(r#"{"deny_network":false}"#.to_owned()))
    );
}

#[test]
fn raw_payload_without_pixels_keeps_its_bytes_and_result() {
    let (mut host, service) = Channel::pair(Limits::default()).unwrap();
    let server = std::thread::spawn(move || {
        child::run_on(service, |request: &Request| {
            Ok(Answer {
                result: serde_json::json!({"op": request.op, "len": 5}),
                pixels: None,
                payload: vec![1, 2, 3, 4, 5],
                fds: Vec::new(),
            })
        })
    });
    let request = Request::new(9, 0, Op::Open, serde_json::json!({}));
    host.send_frame(&Frame::json(serde_json::to_value(&request).unwrap()))
        .unwrap();
    let received = host.recv_reply().unwrap().expect("reply");
    let reply = Reply::from_header(&received.frame.header).unwrap();
    let Reply::Ok(frame) = reply else {
        panic!("expected an ok reply, got {reply:?}")
    };
    assert_eq!(frame.result["len"], 5);
    assert_eq!(
        received.frame.payload,
        vec![1, 2, 3, 4, 5],
        "raw payload of a non-pixel reply was dropped"
    );
    host.shutdown_write().unwrap();
    assert_eq!(server.join().unwrap(), std::process::ExitCode::SUCCESS);
}
