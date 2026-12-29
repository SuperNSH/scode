//! The per-extension runner: one call in flight, latest-wins pending slot, a poll-driven
//! watchdog, a process-wide live cap and sticky faults.
//!
//! Ported from darkline `crates/plugins/src/instance.rs` and the `LIVE` cap of
//! `crates/plugins/src/native.rs` (MIT OR Apache-2.0), with the darkline rule that a fault is
//! sticky until an explicit re-enable. Nothing here starts a thread, a timer or a clock: time
//! arrives as a monotonic millisecond argument on every call, so the embedder's event loop owns
//! every wakeup. The live cap is an owned [`Cap`], not a process global.

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use scode_proto::{ErrorCode, ScodeError, ScodeResult};

/// Maximum concurrently live runners per [`Cap`].
pub const MAX_LIVE: usize = 8;
/// Default call wall-time budget (PRD 070 §8).
pub const DEFAULT_CALL_DEADLINE_MS: u64 = 50;
/// `editor.read` wall-time budget (PRD 070 §8).
pub const EDITOR_READ_DEADLINE_MS: u64 = 200;

/// Why a runner stopped. Sticky: every later request returns the same fault until
/// [`Runner::re_enable`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Fault {
    /// Stable reason code: `fuel`, `epoch`, `memory`, `denied`, `protocol`, `limit`, `unavailable`.
    pub reason: String,
    /// Human detail.
    pub detail: Option<String>,
}

impl Fault {
    /// A fault with no detail.
    #[must_use]
    pub fn new(reason: impl Into<String>) -> Fault {
        Fault {
            reason: reason.into(),
            detail: None,
        }
    }

    /// Attaches a detail.
    #[must_use]
    pub fn with_detail(mut self, detail: impl Into<String>) -> Fault {
        self.detail = Some(detail.into());
        self
    }

    /// The `ScodeError` for this fault.
    #[must_use]
    pub fn to_error(&self) -> ScodeError {
        let code = match self.reason.as_str() {
            "denied" | "memory" => ErrorCode::Permission,
            "epoch" => ErrorCode::Timeout,
            "fuel" | "limit" => ErrorCode::Cancelled,
            "protocol" => ErrorCode::Parse,
            "unavailable" => ErrorCode::Unsupported,
            _ => ErrorCode::Internal,
        };
        let mut error = ScodeError::new(code, format!("extension fault: {}", self.reason));
        if let Some(detail) = &self.detail {
            error = error.with_detail(detail.clone());
        }
        error
    }
}

impl std::fmt::Display for Fault {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match &self.detail {
            Some(detail) => write!(f, "{}: {detail}", self.reason),
            None => f.write_str(&self.reason),
        }
    }
}

/// Counters kept per runner.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Counters {
    /// Calls dispatched (not replaced pendings).
    pub calls: u64,
    /// Requests dropped because a newer one replaced them.
    pub replaced: u64,
    /// Faults recorded.
    pub faults: u64,
    /// Wall milliseconds of the last completed call.
    pub last_ms: u64,
}

/// What the runner asks its [`Backend`] between polls.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Poll {
    /// Still running.
    Pending,
    /// Finished with a reply payload.
    Done(Result<String, Fault>),
}

/// The execution engine under a runner (the wasm instance in the host, a fake in tests).
pub trait Backend {
    /// Starts one call. Returning `Err` faults the runner.
    fn start(&mut self, request: &str) -> Result<(), Fault>;
    /// Non-blocking progress.
    fn poll(&mut self) -> Poll;
    /// Drops the in-flight call (after a fault or a re-enable).
    fn cancel(&mut self);
}

/// Process-wide cap on live runners, owned by the embedder (one per host process).
#[derive(Clone, Debug)]
pub struct Cap {
    live: Arc<AtomicUsize>,
}

impl Default for Cap {
    fn default() -> Cap {
        Cap {
            live: Arc::new(AtomicUsize::new(0)),
        }
    }
}

impl Cap {
    /// A cap of [`MAX_LIVE`].
    #[must_use]
    pub fn new() -> Cap {
        Cap::default()
    }

    /// Runners currently holding a slot.
    #[must_use]
    pub fn live(&self) -> usize {
        self.live.load(Ordering::Relaxed)
    }

    /// Takes a slot, or `Err(limit)` when [`MAX_LIVE`] runners are live.
    pub fn acquire(&self) -> ScodeResult<Slot> {
        let mut live = self.live.load(Ordering::Acquire);
        loop {
            if live >= MAX_LIVE {
                return Err(ScodeError::new(
                    ErrorCode::Cancelled,
                    "too many live extensions",
                ));
            }
            match self.live.compare_exchange_weak(
                live,
                live + 1,
                Ordering::AcqRel,
                Ordering::Acquire,
            ) {
                Ok(_) => {
                    return Ok(Slot {
                        live: Arc::clone(&self.live),
                    });
                }
                Err(actual) => live = actual,
            }
        }
    }
}

/// RAII live slot: decrements the cap on drop, even after a fault.
#[derive(Debug)]
pub struct Slot {
    live: Arc<AtomicUsize>,
}

impl Drop for Slot {
    fn drop(&mut self) {
        self.live.fetch_sub(1, Ordering::AcqRel);
    }
}

/// State of a runner.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum State {
    /// Idle, no call in flight.
    Idle,
    /// A call is in flight.
    Busy,
    /// Faulted; quarantined until re-enabled.
    Quarantined,
}

/// One extension's call runner.
#[derive(Debug)]
pub struct Runner<B: Backend> {
    backend: B,
    pending: Option<String>,
    started_ms: Option<u64>,
    deadline_ms: u64,
    fault: Option<Fault>,
    _slot: Slot,
    counters: Counters,
}

impl<B: Backend> Runner<B> {
    /// Creates a runner holding a live slot from `cap`; `deadline_ms` is the per-call wall budget.
    pub fn new(cap: &Cap, backend: B, deadline_ms: u64) -> ScodeResult<Runner<B>> {
        Ok(Runner {
            backend,
            pending: None,
            started_ms: None,
            deadline_ms,
            fault: None,
            _slot: cap.acquire()?,
            counters: Counters::default(),
        })
    }

    /// Current state.
    #[must_use]
    pub fn state(&self) -> State {
        match (self.fault.as_ref(), self.started_ms) {
            (Some(_), _) => State::Quarantined,
            (None, Some(_)) => State::Busy,
            (None, None) => State::Idle,
        }
    }

    /// The sticky fault, if quarantined.
    #[must_use]
    pub fn fault(&self) -> Option<&Fault> {
        self.fault.as_ref()
    }

    /// The counters.
    #[must_use]
    pub const fn counters(&self) -> &Counters {
        &self.counters
    }

    /// The backend.
    #[must_use]
    pub fn backend(&self) -> &B {
        &self.backend
    }

    /// Submits a request at `now_ms`. Idle: dispatched at once. Busy: replaces the pending
    /// request (latest wins; a flood never creates proportional work). Quarantined: the fault.
    pub fn submit(&mut self, request: String, now_ms: u64) -> ScodeResult<()> {
        if let Some(fault) = &self.fault {
            self.counters.faults += 1;
            return Err(fault.to_error());
        }
        if self.started_ms.is_some() {
            if self.pending.is_some() {
                self.counters.replaced += 1;
            }
            self.pending = Some(request);
            return Ok(());
        }
        self.dispatch(request, now_ms)
    }

    fn dispatch(&mut self, request: String, now_ms: u64) -> ScodeResult<()> {
        match self.backend.start(&request) {
            Ok(()) => {
                self.started_ms = Some(now_ms);
                self.counters.calls += 1;
                Ok(())
            }
            Err(fault) => Err(self.stop(fault).to_error()),
        }
    }

    /// Polls once at `now_ms`. `None`: nothing to report. The watchdog is checked here on every
    /// poll — a call past its deadline faults even if the engine never replies. After a reply,
    /// a replaced pending request is dispatched immediately.
    pub fn poll(&mut self, now_ms: u64) -> Option<Result<String, Fault>> {
        if self.fault.is_some() {
            return None;
        }
        let started = self.started_ms?;
        match self.backend.poll() {
            Poll::Pending => {
                if now_ms.saturating_sub(started) > self.deadline_ms {
                    let fault = Fault::new("limit")
                        .with_detail(format!("call exceeded {} ms", self.deadline_ms));
                    Some(Err(self.stop(fault)))
                } else {
                    None
                }
            }
            Poll::Done(Err(fault)) => Some(Err(self.stop(fault))),
            Poll::Done(Ok(reply)) => {
                self.started_ms = None;
                self.counters.last_ms = now_ms.saturating_sub(started);
                if let Some(next) = self.pending.take()
                    && let Err(error) = self.dispatch(next, now_ms)
                {
                    return self.fault.clone().map(Err).or(Some(Err(
                        Fault::new("protocol").with_detail(error.to_string())
                    )));
                }
                Some(Ok(reply))
            }
        }
    }

    /// Whether a call is in flight.
    #[must_use]
    pub fn busy(&self) -> bool {
        self.started_ms.is_some()
    }

    fn stop(&mut self, fault: Fault) -> Fault {
        self.backend.cancel();
        self.started_ms = None;
        self.pending = None;
        self.counters.faults += 1;
        self.fault = Some(fault.clone());
        fault
    }

    /// Clears a quarantine and puts the runner back (idle). Returns the fault it had.
    pub fn re_enable(&mut self) -> Option<Fault> {
        self.backend.cancel();
        self.started_ms = None;
        self.pending = None;
        self.fault.take()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::VecDeque;

    #[derive(Debug, Default)]
    struct Fake {
        queued: VecDeque<Result<String, Fault>>,
        cancelled: usize,
        started: usize,
    }

    impl Backend for Fake {
        fn start(&mut self, _request: &str) -> Result<(), Fault> {
            self.started += 1;
            Ok(())
        }
        fn poll(&mut self) -> Poll {
            self.queued.pop_front().map_or(Poll::Pending, Poll::Done)
        }
        fn cancel(&mut self) {
            self.cancelled += 1;
        }
    }

    #[test]
    fn cap_is_enforced_and_slots_release_on_drop() {
        let cap = Cap::new();
        let runners: Vec<_> = (0..MAX_LIVE)
            .map(|_| Runner::new(&cap, Fake::default(), 50).unwrap())
            .collect();
        assert_eq!(cap.live(), MAX_LIVE);
        let error = Runner::new(&cap, Fake::default(), 50).unwrap_err();
        assert_eq!(error.code, ErrorCode::Cancelled);
        drop(runners);
        assert_eq!(cap.live(), 0);
    }

    #[test]
    fn latest_wins_replaces_the_pending_request() {
        let mut runner = Runner::new(&Cap::new(), Fake::default(), 50).unwrap();
        runner.submit("a".into(), 0).unwrap();
        runner.submit("b".into(), 1).unwrap();
        runner.submit("c".into(), 2).unwrap();
        assert_eq!(runner.counters().replaced, 1);
        assert_eq!(runner.counters().calls, 1);
        runner
            .backend_mut_for_test()
            .queued
            .push_back(Ok("ra".into()));
        assert_eq!(runner.poll(3), Some(Ok("ra".into())));
        assert!(runner.busy());
        assert_eq!(runner.counters().calls, 2);
        assert_eq!(runner.counters().last_ms, 3);
        runner
            .backend_mut_for_test()
            .queued
            .push_back(Ok("rc".into()));
        assert_eq!(runner.poll(10), Some(Ok("rc".into())));
        assert!(!runner.busy());
        assert_eq!(runner.poll(11), None);
    }

    #[test]
    fn sticky_fault_until_re_enable() {
        let mut runner = Runner::new(&Cap::new(), Fake::default(), 50).unwrap();
        runner.submit("a".into(), 0).unwrap();
        runner.submit("b".into(), 1).unwrap();
        runner
            .backend_mut_for_test()
            .queued
            .push_back(Err(Fault::new("fuel")));
        let error = runner.poll(2).unwrap().unwrap_err();
        assert_eq!(error, Fault::new("fuel"));
        assert_eq!(runner.state(), State::Quarantined);
        assert_eq!(runner.fault(), Some(&Fault::new("fuel")));
        assert_eq!(runner.backend().cancelled, 1);
        let again = runner.submit("c".into(), 3).unwrap_err();
        assert_eq!(again.code, ErrorCode::Cancelled);
        assert_eq!(runner.counters().faults, 2);
        assert_eq!(runner.poll(4), None);
        assert_eq!(runner.re_enable(), Some(Fault::new("fuel")));
        assert_eq!(runner.state(), State::Idle);
        runner.submit("c".into(), 5).unwrap();
        assert_eq!(runner.state(), State::Busy);
    }

    #[test]
    fn poll_driven_watchdog() {
        let mut runner = Runner::new(&Cap::new(), Fake::default(), 50).unwrap();
        runner.submit("a".into(), 100).unwrap();
        assert_eq!(runner.poll(150), None);
        assert_eq!(
            runner.poll(151),
            Some(Err(Fault::new("limit").with_detail("call exceeded 50 ms")))
        );
        assert_eq!(runner.state(), State::Quarantined);
        let error = runner.fault().unwrap().to_error();
        assert_eq!(error.code, ErrorCode::Cancelled);
        assert_eq!(error.detail.as_deref(), Some("call exceeded 50 ms"));
    }

    #[test]
    fn start_failure_faults_and_dispatch_of_pending_failure_is_reported() {
        struct Refuse;
        impl Backend for Refuse {
            fn start(&mut self, _request: &str) -> Result<(), Fault> {
                Err(Fault::new("denied"))
            }
            fn poll(&mut self) -> Poll {
                Poll::Pending
            }
            fn cancel(&mut self) {}
        }
        let mut runner = Runner::new(&Cap::new(), Refuse, 50).unwrap();
        assert_eq!(
            runner.submit("a".into(), 0).unwrap_err().code,
            ErrorCode::Permission
        );
        assert_eq!(runner.state(), State::Quarantined);

        struct OneThenRefuse {
            started: usize,
        }
        impl Backend for OneThenRefuse {
            fn start(&mut self, _request: &str) -> Result<(), Fault> {
                self.started += 1;
                if self.started == 1 {
                    Ok(())
                } else {
                    Err(Fault::new("protocol"))
                }
            }
            fn poll(&mut self) -> Poll {
                Poll::Done(Ok("x".into()))
            }
            fn cancel(&mut self) {}
        }
        let mut runner = Runner::new(&Cap::new(), OneThenRefuse { started: 0 }, 50).unwrap();
        runner.submit("a".into(), 0).unwrap();
        runner.submit("b".into(), 1).unwrap();
        let outcome = runner.poll(2).unwrap();
        assert_eq!(outcome.unwrap_err(), Fault::new("protocol"));
        assert_eq!(runner.state(), State::Quarantined);
        assert_eq!(runner.counters().calls, 1);
    }

    impl Runner<Fake> {
        fn backend_mut_for_test(&mut self) -> &mut Fake {
            &mut self.backend
        }
    }
}
