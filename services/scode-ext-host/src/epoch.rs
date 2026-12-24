//! The ticker: the only thread `scode-ext-host` adds.
//!
//! It owns every clock in the process (`Instant::now` / `SystemTime::now` appear nowhere else
//! in this crate). While a call or an instantiation is in flight it wakes every [`TICK_PERIOD`]
//! and advances the wasmtime epoch by the milliseconds elapsed, so a 50-tick deadline is 50 ms
//! of wall time and a guest looping on a host call (or a start function doing so) is
//! interrupted (fuel alone cannot stop it). When nothing is in
//! flight it blocks on a condvar with no timeout: 0 wakeups at idle.
//!
//! It also drives the two timers of the host:
//! * **idle exit** — armed by the service when the active count drops from above zero to zero
//!   ([`Ticker::set_active`]); cancelled by a later [`Ticker::set_active`] above zero (a new
//!   `activate`), postponed by any request served while it counts ([`Ticker::activity`]). On
//!   expiry the process exits 0 (the socket closes; the supervisor sees EOF and reaps). A
//!   request still being served defers the exit until it is answered and its reply written
//!   ([`REPLY_GRACE`] after the answer).
//! * **kill** — a call in flight longer than [`KILL_AFTER`] gets the epoch pushed far past any
//!   deadline, which traps the guest at its next epoch check (the 2 s hard kill of PRD 070 §8).

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use scode_ext::wasm::Host;

/// Ticker period while a call is in flight.
pub const TICK_PERIOD: Duration = Duration::from_millis(10);
/// Countdown from "0 active" to exit.
pub const IDLE_EXIT: Duration = Duration::from_secs(2);
/// A call in flight this long is killed.
pub const KILL_AFTER: Duration = Duration::from_secs(2);
/// After a request is answered the loop still has to write the reply; the idle exit waits this
/// long for it (the write is a socket send that normally takes microseconds).
pub const REPLY_GRACE: Duration = Duration::from_millis(100);
/// Epoch ticks pushed by a kill or a cancel: far past any per-call or instantiation deadline
/// (both are at most the activation budget, 500 ticks by default).
pub const PUSH_TICKS: u64 = 1_000_000;

struct Timers {
    in_flight: u32,
    active: usize,
    serving: u32,
    served_at: Option<Instant>,
    idle_deadline: Option<Instant>,
    in_flight_since: Option<Instant>,
}

struct Shared {
    host: Host,
    timers: Mutex<Timers>,
    cv: Condvar,
    ticks: AtomicU64,
    now_ms: AtomicU64,
    kills: AtomicU64,
    origin: Instant,
    wall_base_ms: u64,
}

/// Handle to the ticker thread; cloning shares the thread.
#[derive(Clone)]
pub struct Ticker {
    shared: Arc<Shared>,
}

impl std::fmt::Debug for Ticker {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Ticker")
            .field("now_ms", &self.now_ms())
            .field("ticks", &self.ticks())
            .field("kills", &self.shared.kills.load(Ordering::Relaxed))
            .finish()
    }
}

impl Ticker {
    /// Starts the ticker thread for `host`. The thread lives until the process exits.
    pub fn spawn(host: Host) -> Ticker {
        let origin = Instant::now();
        let wall_base_ms = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|since| since.as_millis() as u64)
            .unwrap_or(0);
        let ticker = Ticker {
            shared: Arc::new(Shared {
                host: host.clone(),
                timers: Mutex::new(Timers {
                    in_flight: 0,
                    active: 0,
                    serving: 0,
                    served_at: None,
                    idle_deadline: None,
                    in_flight_since: None,
                }),
                cv: Condvar::new(),
                ticks: AtomicU64::new(0),
                now_ms: AtomicU64::new(0),
                kills: AtomicU64::new(0),
                origin,
                wall_base_ms,
            }),
        };
        let thread_shared = Arc::clone(&ticker.shared);
        let spawned = std::thread::Builder::new()
            .name("scode-ext-ticker".into())
            .spawn(move || run(thread_shared));
        if spawned.is_err() {
            eprintln!(
                "scode-ext-host: ticker thread could not be started; running without epoch interruption"
            );
        }
        ticker
    }

    /// Monotonic milliseconds since the ticker started (its clock only; coarse while idle).
    #[must_use]
    pub fn now_ms(&self) -> u64 {
        self.shared.now_ms.load(Ordering::Relaxed)
    }

    /// Wall-clock Unix milliseconds (base captured at start + the monotonic clock).
    #[must_use]
    pub fn wall_ms(&self) -> u64 {
        self.shared.wall_base_ms + self.now_ms()
    }

    /// Epoch ticks pushed so far.
    #[must_use]
    pub fn ticks(&self) -> u64 {
        self.shared.ticks.load(Ordering::Relaxed)
    }

    /// Calls killed by the 2 s rule so far.
    #[must_use]
    pub fn kills(&self) -> u64 {
        self.shared.kills.load(Ordering::Relaxed)
    }

    /// Whether the idle-exit countdown is armed.
    #[must_use]
    pub fn idle_armed(&self) -> bool {
        self.shared
            .timers
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .idle_deadline
            .is_some()
    }

    /// Marks the start of a guest call: the ticker wakes every [`TICK_PERIOD`] until the
    /// returned guard is dropped.
    pub fn enter(&self) -> InFlight {
        let mut timers = self.lock();
        if timers.in_flight == 0 {
            timers.in_flight_since = Some(Instant::now());
        }
        timers.in_flight += 1;
        drop(timers);
        self.shared.cv.notify_all();
        InFlight {
            shared: Arc::clone(&self.shared),
        }
    }

    /// Marks a request being served (defers the idle exit until it is answered, then for
    /// [`REPLY_GRACE`] more so the reply is written first).
    pub fn serving(&self) -> Serving {
        self.lock().serving += 1;
        Serving {
            shared: Arc::clone(&self.shared),
        }
    }

    /// Publishes the active-extension count. Dropping to 0 arms the countdown; any count above
    /// 0 disarms it.
    pub fn set_active(&self, active: usize) {
        let mut timers = self.lock();
        if active > 0 {
            timers.idle_deadline = None;
        } else if timers.active > 0 {
            timers.idle_deadline = Some(Instant::now() + IDLE_EXIT);
        }
        timers.active = active;
        drop(timers);
        self.shared.cv.notify_all();
    }

    /// Postpones an armed idle-exit countdown to two seconds from now (a request arrived
    /// while it was counting down). A disarmed ticker is left alone; [`Self::set_active`] with a
    /// count above zero is what disarms it for good.
    pub fn activity(&self) {
        let mut timers = self.lock();
        if timers.idle_deadline.is_some() {
            timers.idle_deadline = Some(Instant::now() + IDLE_EXIT);
        }
        drop(timers);
        self.shared.cv.notify_all();
    }

    /// Pushes the epoch far ahead so a guest in flight traps at its next check (cancellation).
    pub fn interrupt(&self) {
        self.push(PUSH_TICKS);
    }

    fn push(&self, ticks: u64) {
        self.shared.host.bump_epoch(ticks);
        self.shared.ticks.fetch_add(ticks, Ordering::Relaxed);
        self.shared.cv.notify_all();
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Timers> {
        self.shared.timers.lock().unwrap_or_else(|e| e.into_inner())
    }
}

/// Guard for one in-flight guest call.
pub struct InFlight {
    shared: Arc<Shared>,
}

impl std::fmt::Debug for InFlight {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("InFlight")
    }
}

impl Drop for InFlight {
    fn drop(&mut self) {
        let mut timers = self.shared.timers.lock().unwrap_or_else(|e| e.into_inner());
        timers.in_flight = timers.in_flight.saturating_sub(1);
        if timers.in_flight == 0 {
            timers.in_flight_since = None;
        }
        drop(timers);
        self.shared.cv.notify_all();
    }
}

/// Guard for one request being served.
pub struct Serving {
    shared: Arc<Shared>,
}

impl std::fmt::Debug for Serving {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Serving")
    }
}

impl Drop for Serving {
    fn drop(&mut self) {
        let mut timers = self.shared.timers.lock().unwrap_or_else(|e| e.into_inner());
        timers.serving = timers.serving.saturating_sub(1);
        timers.served_at = Some(Instant::now());
        drop(timers);
        self.shared.cv.notify_all();
    }
}

fn run(shared: Arc<Shared>) {
    let host = &shared.host;
    let mut last_tick: Option<Instant> = None;
    loop {
        let mut timers = shared.timers.lock().unwrap_or_else(|e| e.into_inner());
        let now = Instant::now();
        shared.now_ms.store(
            now.duration_since(shared.origin).as_millis() as u64,
            Ordering::Relaxed,
        );
        if timers.in_flight > 0 {
            let since = last_tick.map_or(Duration::ZERO, |at| now - at);
            if last_tick.is_none() {
                last_tick = Some(now);
                timers = wait_for(&shared, timers, TICK_PERIOD);
                continue;
            }
            if since < TICK_PERIOD {
                timers = wait_for(&shared, timers, TICK_PERIOD - since);
                continue;
            }
            let ticks = since.as_millis().max(1) as u64;
            host.bump_epoch(ticks);
            shared.ticks.fetch_add(ticks, Ordering::Relaxed);
            last_tick = Some(now);
            if timers
                .in_flight_since
                .is_some_and(|since| now - since >= KILL_AFTER)
            {
                host.bump_epoch(PUSH_TICKS);
                shared.ticks.fetch_add(PUSH_TICKS, Ordering::Relaxed);
                shared.kills.fetch_add(1, Ordering::Relaxed);
                timers.in_flight_since = Some(now);
            }
            drop(timers);
            shared.cv.notify_all();
            continue;
        }
        last_tick = None;
        match timers.idle_deadline {
            Some(deadline) if now >= deadline => {
                let reply_written = timers
                    .served_at
                    .is_none_or(|answered| now >= answered + REPLY_GRACE);
                if timers.serving == 0 && reply_written {
                    drop(timers);
                    std::process::exit(0);
                }
                timers = match timers.served_at {
                    Some(answered) if timers.serving == 0 => wait_for(
                        &shared,
                        timers,
                        (answered + REPLY_GRACE).saturating_duration_since(now),
                    ),
                    _ => shared
                        .cv
                        .wait(timers)
                        .unwrap_or_else(|error| error.into_inner()),
                }
            }
            Some(deadline) => {
                timers = wait_for(&shared, timers, deadline - now);
            }
            None => {
                timers = shared
                    .cv
                    .wait(timers)
                    .unwrap_or_else(|error| error.into_inner());
            }
        }
    }
}

fn wait_for<'a>(
    shared: &Shared,
    timers: std::sync::MutexGuard<'a, Timers>,
    timeout: Duration,
) -> std::sync::MutexGuard<'a, Timers> {
    shared
        .cv
        .wait_timeout(timers, timeout)
        .unwrap_or_else(|error| error.into_inner())
        .0
}
