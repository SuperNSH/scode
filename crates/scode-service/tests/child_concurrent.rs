//! `child::run_concurrent_on`: `cancel` is answered while a long request runs, the cancelled
//! reply is `E_CANCELLED`, EOF exits 0 promptly, and the idle loop is two threads (main + worker).

mod common;

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use common::wait_until;
use scode_proto::{ErrorCode, ScodeError, ScodeResult};
use scode_service::child::{Answer, CancelHook, Dispatch, run_concurrent_on};
use scode_service::ipc::{Channel, Frame, Limits, Op, Reply, Request, WireError};

struct Slow {
    hook: Option<CancelHook>,
    cancelled: Arc<AtomicBool>,
}

impl Dispatch for Slow {
    fn set_cancel_hook(&mut self, hook: CancelHook) {
        self.hook = Some(hook);
    }

    fn call(&mut self, request: &Request) -> ScodeResult<Answer> {
        match &request.op {
            Op::Custom(name) if name == "slow" => {
                let flag = self.cancelled.clone();
                let _tracked = self
                    .hook
                    .as_ref()
                    .expect("hook installed")
                    .track(request.generation, move || {
                        flag.store(true, Ordering::Release)
                    });
                let started = Instant::now();
                while started.elapsed() < Duration::from_secs(2) {
                    if self.cancelled.load(Ordering::Acquire) {
                        return Err(ScodeError::new(ErrorCode::Cancelled, "cancelled"));
                    }
                    std::thread::sleep(Duration::from_millis(5));
                }
                Ok(Answer::from(serde_json::json!({ "done": true })))
            }
            Op::Custom(name) if name == "workers" => {
                Ok(Answer::from(serde_json::json!({ "workers": workers() })))
            }
            other => Ok(Answer::from(serde_json::json!({ "op": other }))),
        }
    }
}

/// The tests count this process's threads: one connection at a time.
static SERIAL: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn serial() -> std::sync::MutexGuard<'static, ()> {
    SERIAL.lock().unwrap_or_else(|e| e.into_inner())
}

fn spawn() -> (
    Channel,
    Arc<AtomicBool>,
    std::thread::JoinHandle<std::process::ExitCode>,
) {
    let (host, service) = Channel::pair(Limits::default()).unwrap();
    let cancelled = Arc::new(AtomicBool::new(false));
    let dispatch = Slow {
        hook: None,
        cancelled: cancelled.clone(),
    };
    let server = std::thread::spawn(move || run_concurrent_on(service, dispatch));
    (host, cancelled, server)
}

/// Threads named `scode-worker` in this process (the tests share it, so names, not totals).
fn workers() -> usize {
    let Ok(tasks) = std::fs::read_dir("/proc/self/task") else {
        return 0;
    };
    tasks
        .filter_map(|task| task.ok())
        .filter(|task| {
            std::fs::read_to_string(task.path().join("comm"))
                .map(|comm| comm.trim() == "scode-worker")
                .unwrap_or(false)
        })
        .count()
}

fn send(host: &Channel, id: u64, generation: u32, op: Op, params: serde_json::Value) {
    let request = Request::new(id, generation, op, params);
    host.send_frame(&Frame::json(serde_json::to_value(&request).unwrap()))
        .unwrap();
}

fn recv(host: &mut Channel) -> Reply {
    Reply::from_header(&host.recv_reply().unwrap().expect("reply").frame.header).unwrap()
}

#[test]
fn cancel_during_a_slow_call_answers_at_once_and_the_slow_reply_is_cancelled() {
    let _serial = serial();
    let (mut host, _cancelled, server) = spawn();
    send(
        &host,
        1,
        0,
        Op::Custom("slow".into()),
        serde_json::json!({}),
    );
    std::thread::sleep(Duration::from_millis(100));
    let started = Instant::now();
    send(&host, 2, 0, Op::Cancel, serde_json::json!({ "gen": 0 }));
    let cancel_reply = recv(&mut host);
    let cancel_ms = started.elapsed().as_millis();
    assert_eq!(cancel_reply.id(), 2, "{cancel_reply:?}");
    assert!(matches!(cancel_reply, Reply::Ok(_)), "{cancel_reply:?}");
    assert!(cancel_ms < 50, "cancel answered after {cancel_ms} ms");
    let slow = recv(&mut host);
    assert!(
        matches!(&slow, Reply::Err(frame) if frame.id == 1 && frame.error.code == ErrorCode::Cancelled),
        "{slow:?}"
    );
    assert!(started.elapsed() < Duration::from_millis(150));
    host.shutdown_write().unwrap();
    let started = Instant::now();
    assert_eq!(server.join().unwrap(), std::process::ExitCode::SUCCESS);
    assert!(started.elapsed() < Duration::from_millis(50));
}

#[test]
fn eof_exits_zero_promptly_and_the_idle_loop_is_main_plus_one_worker() {
    let _serial = serial();
    let (mut host, _cancelled, server) = spawn();
    send(
        &host,
        1,
        0,
        Op::Custom("workers".into()),
        serde_json::json!({}),
    );
    let reply = recv(&mut host);
    let Reply::Ok(frame) = reply else {
        panic!("{reply:?}")
    };
    assert_eq!(
        frame.result["workers"], 1,
        "exactly one worker thread while idle"
    );
    std::thread::sleep(Duration::from_millis(50));
    assert_eq!(workers(), 1, "no further thread appeared while idle");
    let started = Instant::now();
    host.shutdown_write().unwrap();
    assert_eq!(server.join().unwrap(), std::process::ExitCode::SUCCESS);
    assert!(started.elapsed() < Duration::from_millis(50));
    assert!(
        wait_until(Duration::from_secs(2), || workers() == 0),
        "worker thread still alive after EOF"
    );
}

#[test]
fn cancelled_generations_do_not_start_and_new_ones_do() {
    let _serial = serial();
    let (mut host, _cancelled, server) = spawn();
    send(&host, 1, 0, Op::Cancel, serde_json::json!({ "gen": 0 }));
    assert_eq!(recv(&mut host).id(), 1);
    send(&host, 2, 0, Op::Status, serde_json::json!({}));
    let stale = recv(&mut host);
    assert!(
        matches!(&stale, Reply::Err(frame) if frame.id == 2 && frame.error.code == ErrorCode::Cancelled
            && frame.error.detail.as_deref() == Some("cancelled before start")),
        "{stale:?}"
    );
    send(&host, 3, 1, Op::Status, serde_json::json!({}));
    assert!(matches!(recv(&mut host), Reply::Ok(frame) if frame.id == 3 && frame.generation == 1));
    host.shutdown_write().unwrap();
    assert_eq!(server.join().unwrap(), std::process::ExitCode::SUCCESS);
}

#[test]
fn hook_tracks_and_fires_in_flight_cancellers() {
    let hook = CancelHook::default();
    assert_eq!(hook.cancelled_through(), None);
    assert!(!hook.is_cancelled(1));
    assert!(!hook.is_cancelled(0));
    let fired = Arc::new(AtomicBool::new(false));
    let flag = fired.clone();
    let tracked = hook.track(1, move || flag.store(true, Ordering::Release));
    assert_eq!(hook.cancel_through(0), 0);
    assert!(!fired.load(Ordering::Acquire));
    assert_eq!(hook.cancel_through(1), 1);
    assert!(fired.load(Ordering::Acquire));
    drop(tracked);
    assert_eq!(hook.cancel_through(2), 0);
    assert_eq!(hook.cancelled_through(), Some(2));
    assert!(hook.is_cancelled(1));
    let late = Arc::new(AtomicBool::new(false));
    let flag = late.clone();
    let _tracked = hook.track(1, move || flag.store(true, Ordering::Release));
    assert!(
        late.load(Ordering::Acquire),
        "already-cancelled generation fires at once"
    );
}

/// M16 (wire form): `cancel { gen, scope }` cancels only the requests registered under that
/// scope; a request of another scope queued behind the cancelled one runs to completion, the
/// generation is untouched and a later request of the cancelled scope is served.
struct Scoped {
    hook: Option<CancelHook>,
}

impl Dispatch for Scoped {
    fn set_cancel_hook(&mut self, hook: CancelHook) {
        self.hook = Some(hook);
    }

    fn call(&mut self, request: &Request) -> ScodeResult<Answer> {
        let flag = Arc::new(AtomicBool::new(false));
        let hook = self.hook.as_ref().expect("hook installed");
        let _tracked = hook.track_scoped(request.generation, request.scope.as_deref(), {
            let flag = Arc::clone(&flag);
            move || flag.store(true, Ordering::Release)
        });
        assert_eq!(_tracked.token().scope(), request.scope.as_deref());
        let started = Instant::now();
        while started.elapsed() < Duration::from_millis(600) {
            if flag.load(Ordering::Acquire) {
                return Err(ScodeError::new(ErrorCode::Cancelled, "cancelled"));
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        Ok(Answer::from(serde_json::json!({ "op": request.op })))
    }
}

fn send_scoped(host: &Channel, id: u64, generation: u32, op: Op, scope: &str) {
    let request = Request::scoped(id, generation, op, serde_json::json!({}), scope);
    host.send_frame(&Frame::json(serde_json::to_value(&request).unwrap()))
        .unwrap();
}

#[test]
fn m16_a_scoped_cancel_on_the_wire_cancels_only_the_matching_scope() {
    let _serial = serial();
    let (mut host, service) = Channel::pair(Limits::default()).unwrap();
    let server = std::thread::spawn(move || run_concurrent_on(service, Scoped { hook: None }));
    send_scoped(&host, 1, 0, Op::Find, "search");
    std::thread::sleep(Duration::from_millis(100));
    send_scoped(&host, 2, 0, Op::Render, "render");
    let cancelled_at = Instant::now();
    send(
        &host,
        3,
        0,
        Op::Cancel,
        serde_json::json!({ "gen": 0, "scope": "search" }),
    );
    let cancel = recv(&mut host);
    assert!(
        matches!(&cancel, Reply::Ok(frame) if frame.id == 3 && frame.result["cancelled"].as_u64().is_some_and(|n| n >= 1)),
        "{cancel:?}"
    );
    let search = recv(&mut host);
    assert!(
        matches!(&search, Reply::Err(frame) if frame.id == 1 && frame.error.code == ErrorCode::Cancelled),
        "{search:?}"
    );
    assert!(
        cancelled_at.elapsed() < Duration::from_millis(400),
        "search answered after {:?}",
        cancelled_at.elapsed()
    );
    let render = recv(&mut host);
    assert!(
        matches!(&render, Reply::Ok(frame) if frame.id == 2 && frame.result["op"] == "render" && frame.generation == 0),
        "render of another scope must complete: {render:?}"
    );
    send_scoped(&host, 4, 0, Op::Find, "search");
    assert!(matches!(recv(&mut host), Reply::Ok(frame) if frame.id == 4));
    host.shutdown_write().unwrap();
    assert_eq!(server.join().unwrap(), std::process::ExitCode::SUCCESS);
}

#[test]
fn hook_cancel_scope_fires_only_the_matching_scope_and_bumps_nothing() {
    let hook = CancelHook::default();
    let fired = |scope: Option<&str>| {
        let flag = Arc::new(AtomicBool::new(false));
        let tracked = match scope {
            Some(scope) => hook.track_scoped(0, Some(scope), {
                let flag = Arc::clone(&flag);
                move || flag.store(true, Ordering::Release)
            }),
            None => hook.track(0, {
                let flag = Arc::clone(&flag);
                move || flag.store(true, Ordering::Release)
            }),
        };
        assert!(tracked.token().scope() == scope);
        (tracked, flag)
    };
    let (search, search_flag) = fired(Some("search"));
    let (render, render_flag) = fired(Some("render"));
    let (plain, plain_flag) = fired(None);
    assert_eq!(hook.cancel_scope("search"), 1);
    assert!(search_flag.load(Ordering::Acquire));
    assert!(search.token().is_cancelled());
    assert!(!render_flag.load(Ordering::Acquire));
    assert!(!plain_flag.load(Ordering::Acquire));
    assert_eq!(
        hook.cancelled_through(),
        None,
        "a scoped cancel bumps nothing"
    );
    assert!(!hook.is_cancelled(0));
    assert_eq!(hook.cancel_scope("nothing"), 0);
    assert_eq!(
        hook.cancel_through(0),
        2,
        "an unscoped cancel fires every scope"
    );
    assert!(render_flag.load(Ordering::Acquire));
    assert!(plain_flag.load(Ordering::Acquire));
    assert_eq!(hook.cancelled_through(), Some(0));
    drop((search, render, plain));
    assert_eq!(hook.cancel_scope("search"), 0);
}

#[test]
fn dispatch_errors_are_relayed_as_error_replies() {
    let _serial = serial();
    let (mut host, service) = Channel::pair(Limits::default()).unwrap();
    let server = std::thread::spawn(move || {
        run_concurrent_on(service, |_request: &Request| {
            Err(ScodeError::new(ErrorCode::NotFound, "nothing here"))
        })
    });
    send(&host, 9, 0, Op::Find, serde_json::json!({}));
    assert_eq!(
        recv(&mut host),
        Reply::error(
            9,
            0,
            WireError::new(ErrorCode::NotFound, "nothing here", None)
        )
    );
    host.shutdown_write().unwrap();
    assert_eq!(server.join().unwrap(), std::process::ExitCode::SUCCESS);
}

/// The reply counts jobs, not registrations: a request is registered when it arrives and again
/// by the dispatch's own `track`. One running, tracked request and one queued behind it are two.
#[test]
fn cancel_reply_counts_a_tracked_request_once() {
    let _serial = serial();
    let (mut host, cancelled, server) = spawn();
    send(
        &host,
        1,
        1,
        Op::Custom("slow".into()),
        serde_json::json!({}),
    );
    send(&host, 2, 1, Op::Find, serde_json::json!({}));
    std::thread::sleep(Duration::from_millis(200));
    send(&host, 3, 1, Op::Cancel, serde_json::json!({ "gen": 1 }));
    let reply = recv(&mut host);
    assert!(
        matches!(&reply, Reply::Ok(frame) if frame.id == 3 && frame.result["cancelled"] == 2),
        "{reply:?}"
    );
    assert!(cancelled.load(Ordering::Acquire));
    for id in [1, 2] {
        let reply = recv(&mut host);
        assert!(
            matches!(&reply, Reply::Err(frame) if frame.id == id && frame.error.code == ErrorCode::Cancelled),
            "{reply:?}"
        );
    }
    host.shutdown_write().unwrap();
    assert_eq!(server.join().unwrap(), std::process::ExitCode::SUCCESS);
}
