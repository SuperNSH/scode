//! Memory discipline: budgets for reader-core's caches and the process-wide live-bytes cap.
//!
//! cgroup v2 `memory.max` is `E_UNSUPPORTED` on this box (`EBUSY` on `subtree_control`, measured
//! in `research/notes/core-service.md`), so the cap is `memtag`-only: the counting allocator's
//! live total is read before every operation and polled while one runs; past
//! [`CAP_BYTES`] the operation's cancel token is set and the reply is `E_CANCELLED "memory cap"`.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::JoinHandle;
use std::time::Duration;

use reader_core::memtag::{self, Tag};
use reader_core::render::CancelToken;
use reader_core::{
    set_default_text_index_budget, set_display_list_budget, set_glyph_budget, trim_caches,
};
use scode_proto::{ErrorCode, ScodeError, ScodeResult};
use scode_service::child::CancelHook;
use serde_json::json;

/// The memory budget B the cache budgets are shares of (the FFI rule: lists B/2, glyph B/16,
/// text index B/4).
pub const BUDGET: usize = 128 << 20;
/// Live heap bytes (as `memtag` counts them) past which an operation is cancelled.
pub const CAP_BYTES: isize = 512 << 20;
/// How often the watchdog reads the live total.
const POLL: Duration = Duration::from_millis(25);

/// Sets every reader-core budget once, at start.
pub fn install_budgets() {
    set_display_list_budget(BUDGET / 2);
    set_glyph_budget(BUDGET / 16);
    set_default_text_index_budget(BUDGET / 4);
}

/// Live bytes the counting allocator has charged and nothing has freed.
#[must_use]
pub fn live_bytes() -> isize {
    if memtag::installed() {
        memtag::live_bytes()
    } else {
        0
    }
}

/// `E_CANCELLED "memory cap"` when the process is already past [`CAP_BYTES`].
pub fn check_before() -> ScodeResult<()> {
    if live_bytes() > CAP_BYTES {
        return Err(ScodeError::new(ErrorCode::Cancelled, "memory cap")
            .with_detail(format!("live {} bytes > cap {CAP_BYTES}", live_bytes())));
    }
    Ok(())
}

/// A per-operation watchdog thread: polls [`live_bytes`] every [`POLL`] and cancels `token` past
/// [`CAP_BYTES`]. Woken and joined when dropped, so nothing stays behind between operations.
pub struct Watchdog {
    over: Arc<AtomicBool>,
    stop: Arc<(Mutex<bool>, Condvar)>,
    thread: Option<JoinHandle<()>>,
}

impl Watchdog {
    /// Starts watching for `token`.
    pub fn start(token: CancelToken) -> Self {
        let over = Arc::new(AtomicBool::new(false));
        let stop = Arc::new((Mutex::new(false), Condvar::new()));
        let (flag, stopped, tick) = (over.clone(), stop.clone(), token.clone());
        let thread = std::thread::Builder::new()
            .name("scode-pdf-memcap".into())
            .spawn(move || {
                loop {
                    if memtag::live_bytes() > CAP_BYTES {
                        flag.store(true, Ordering::Release);
                        tick.cancel();
                        return;
                    }
                    let (lock, cv) = &*stopped;
                    let done = lock.lock().unwrap_or_else(|e| e.into_inner());
                    let (done, _) = cv
                        .wait_timeout_while(done, POLL, |done| !*done)
                        .unwrap_or_else(|e| e.into_inner());
                    if *done || tick.is_cancelled() {
                        return;
                    }
                }
            })
            .ok();
        Self { over, stop, thread }
    }

    /// Whether the cap was hit while watching.
    #[must_use]
    pub fn over(&self) -> bool {
        self.over.load(Ordering::Acquire)
    }
}

impl Drop for Watchdog {
    fn drop(&mut self) {
        if self.thread.is_some() {
            let (lock, cv) = &*self.stop;
            *lock.lock().unwrap_or_else(|e| e.into_inner()) = true;
            cv.notify_all();
            if let Some(thread) = self.thread.take() {
                let _ = thread.join();
            }
        }
    }
}

/// One operation's cancellation context: the child loop's hook and the request's generation.
#[derive(Clone)]
pub struct Guard {
    hook: CancelHook,
    generation: u32,
}

impl Guard {
    /// A guard for a request of `generation`.
    pub fn new(hook: CancelHook, generation: u32) -> Self {
        Self { hook, generation }
    }

    /// Runs `work` under `tag` with a fresh cancel token registered in the hook (so `cancel`
    /// fires it at once), after the pre-check and watched by a [`Watchdog`]. A reader-core
    /// `Cancelled` error while the watchdog fired becomes `E_CANCELLED "memory cap"`; other
    /// reader-core errors map through [`crate::service::reader_error`].
    pub fn run<T>(
        &self,
        tag: Tag,
        work: impl FnOnce(&CancelToken) -> reader_core::Result<T>,
    ) -> ScodeResult<T> {
        check_before()?;
        let token = CancelToken::new();
        let flag = token.clone();
        let _tracked = self.hook.track(self.generation, move || flag.cancel());
        let _tag = memtag::scope(tag);
        let watchdog = Watchdog::start(token.clone());
        let out = work(&token);
        let over = watchdog.over();
        drop(watchdog);
        match out {
            Err(error) if error.kind == reader_core::ErrorKind::Cancelled && over => {
                Err(ScodeError::new(ErrorCode::Cancelled, "memory cap")
                    .with_detail(format!("live {CAP_BYTES}+ bytes")))
            }
            other => other.map_err(crate::service::reader_error),
        }
    }
}

/// `status {}`: the document's page count, `memtag`'s report, the generation and the thread count
/// (`null` under the sandbox, where `/proc` is not readable; the host reads `/proc/<pid>/task`).
pub fn status(page_count: Option<usize>, generation: u32) -> serde_json::Value {
    let threads = std::fs::read_dir("/proc/self/task").ok().map(|d| d.count());
    json!({
        "pageCount": page_count,
        "memtag": memtag::report(),
        "liveBytes": live_bytes(),
        "peakBytes": memtag::peak_bytes(),
        "gen": generation,
        "threads": threads,
    })
}

/// Releases what the closed document left in the process-wide caches.
pub fn release_caches() {
    trim_caches(true);
    reader_core::trim_thread_caches();
}
