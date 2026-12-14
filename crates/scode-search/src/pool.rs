//! Ordered worker pool shared by text and structural search.
//!
//! Shape (`SearchCancel.tla`, rust-shared-work / rust-parallel-cache
//! skills): one producer thread assigns dispatch sequence numbers
//! and hands paths to a bounded pending window; `workers` std
//! threads run the per-file search; the calling thread is the
//! dispatcher and emits completed files strictly in sequence
//! order. The window bound (`MAX_INFLIGHT_FILES`) caps how far
//! dispatch can run ahead of emission, so a slow early file cannot
//! let later results accumulate without bound, and the channels
//! between stages are `sync_channel`s with small fixed capacities
//! on top of that window.
//!
//! Cancellation: the producer polls the token while waiting for a
//! window slot, workers check the token inside the per-file search
//! (per match / per 2k tree nodes), and the dispatcher re-checks
//! the generation before every emission (`DropStale`). On any stop
//! — cancel, sink refusal, or first worker error — the dispatcher
//! keeps draining (discarding) results until every dispatched file
//! has reported back, then joins the producer and all workers
//! before returning. That is the "no worker alive after ack"
//! invariant made structural: the join is unconditional.

use scode_proto::{ScodeError, ScodeResult};
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, mpsc};
use std::time::Duration;

struct WindowState {
    dispatched: u64,
    emitted: u64,
    closed: bool,
    total: u64,
}

struct Window {
    state: Mutex<WindowState>,
    changed: Condvar,
    stop: AtomicBool,
    error: Mutex<Option<ScodeError>>,
}

impl Window {
    fn new() -> Self {
        Self {
            state: Mutex::new(WindowState {
                dispatched: 0,
                emitted: 0,
                closed: false,
                total: 0,
            }),
            changed: Condvar::new(),
            stop: AtomicBool::new(false),
            error: Mutex::new(None),
        }
    }

    fn request_stop(&self) {
        self.stop.store(true, Ordering::Release);
        self.changed.notify_all();
    }

    fn is_stopped(&self) -> bool {
        self.stop.load(Ordering::Acquire)
    }

    fn close(&self, total: u64) {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        state.closed = true;
        state.total = total;
        drop(state);
        self.changed.notify_all();
    }

    fn closed_total(&self) -> Option<u64> {
        let state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        state.closed.then_some(state.total)
    }

    fn record_error(&self, error: ScodeError) {
        let mut slot = self.error.lock().unwrap_or_else(|e| e.into_inner());
        if slot.is_none() {
            *slot = Some(error);
        }
        drop(slot);
        self.request_stop();
    }

    fn worker_error(&self) -> bool {
        self.error
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .is_some()
    }

    fn take_error(&self) -> Option<ScodeError> {
        self.error.lock().unwrap_or_else(|e| e.into_inner()).take()
    }
}

struct Job {
    seq: u64,
    path: PathBuf,
}

struct FileResult<Item> {
    seq: u64,
    path: PathBuf,
    items: Vec<Item>,
}

/// Producer handle handed to the produce closure. Cloning shares
/// the window, sequence counter and channels; the parallel walker
/// clones it per walker thread.
pub(crate) struct Producer {
    tx: mpsc::SyncSender<Job>,
    window: Arc<Window>,
    seq: Arc<AtomicU64>,
    cancel: crate::cancel::CancelToken,
    generation: u64,
}

impl Clone for Producer {
    fn clone(&self) -> Self {
        Self {
            tx: self.tx.clone(),
            window: Arc::clone(&self.window),
            seq: Arc::clone(&self.seq),
            cancel: self.cancel.clone(),
            generation: self.generation,
        }
    }
}

impl Producer {
    /// Assigns the next sequence number and enqueues `path`,
    /// waiting for a window slot. Returns false when the run is
    /// stopping (cancelled, sink refused, or a worker failed):
    /// the caller should stop producing immediately.
    pub(crate) fn send(&self, path: PathBuf) -> bool {
        // Reserve a window slot atomically with the bound check.
        {
            let mut state = self.window.state.lock().unwrap_or_else(|e| e.into_inner());
            loop {
                if self.window.is_stopped() || !self.cancel.is_current(self.generation) {
                    return false;
                }
                if state.dispatched - state.emitted < crate::MAX_INFLIGHT_FILES {
                    state.dispatched += 1;
                    break;
                }
                let (guard, _) = self
                    .window
                    .changed
                    .wait_timeout(state, Duration::from_millis(2))
                    .unwrap_or_else(|e| e.into_inner());
                state = guard;
            }
        }
        if self.window.is_stopped() || !self.cancel.is_current(self.generation) {
            // Release the reservation so dispatch totals stay
            // consistent; sequence numbers are consumed only by
            // jobs actually enqueued below.
            let mut state = self.window.state.lock().unwrap_or_else(|e| e.into_inner());
            state.dispatched -= 1;
            drop(state);
            self.window.changed.notify_all();
            return false;
        }
        let seq = self.seq.fetch_add(1, Ordering::AcqRel);
        if self.tx.send(Job { seq, path }).is_err() {
            let mut state = self.window.state.lock().unwrap_or_else(|e| e.into_inner());
            state.dispatched -= 1;
            drop(state);
            self.window.changed.notify_all();
            return false;
        }
        true
    }
}

/// What a pool run ended with.
pub(crate) struct PoolOutcome {
    /// Files dispatched to workers.
    pub dispatched: usize,
    /// First worker error, if any.
    pub error: Option<ScodeError>,
}

/// Resolves the worker count: `0` means "available parallelism,
/// capped", explicit values are clamped to `[1, 64]`.
pub(crate) fn resolve_workers(workers: usize) -> usize {
    if workers == 0 {
        std::thread::available_parallelism()
            .map(|n| n.get())
            .unwrap_or(4)
            .clamp(1, 64)
    } else {
        workers.clamp(1, 64)
    }
}

/// Runs the ordered pool.
///
/// * `produce` runs on its own thread and calls
///   [`Producer::send`] per file; it must return once `send`
///   returns false.
/// * `work` runs on worker threads, once per file, and returns
///   that file's matches.
/// * `emit` runs on the calling thread in dispatch order with
///   `(path, items)`; returning false stops the run (like a sink
///   returning false). It is called with an empty `items` for
///   files with no matches, so sinks observe `on_file` /
///   `on_file_done` for every dispatched file up to the stop
///   point — unless the run is already cancelled/stopping, in
///   which case remaining files are discarded silently.
pub(crate) fn run_ordered<Item, Produce, Work, Emit>(
    workers: usize,
    cancel: &crate::cancel::CancelToken,
    produce: Produce,
    work: Work,
    mut emit: Emit,
) -> PoolOutcome
where
    Item: Send + 'static,
    Produce: FnOnce(Producer) + Send + 'static,
    Work: Fn(&PathBuf, &crate::cancel::CancelToken, u64) -> ScodeResult<Vec<Item>>
        + Send
        + Sync
        + 'static,
    Emit: FnMut(&PathBuf, Vec<Item>) -> bool,
{
    let generation = cancel.generation();
    let workers = resolve_workers(workers);
    let window = Arc::new(Window::new());
    let (job_tx, job_rx) = mpsc::sync_channel::<Job>(workers.saturating_mul(4).max(16));
    let (res_tx, res_rx) =
        mpsc::sync_channel::<FileResult<Item>>(workers.saturating_mul(4).max(16));
    let work = Arc::new(work);

    let producer_handle = {
        let window = Arc::clone(&window);
        let seq = Arc::new(AtomicU64::new(0));
        let producer = Producer {
            tx: job_tx,
            window: Arc::clone(&window),
            seq: Arc::clone(&seq),
            cancel: cancel.clone(),
            generation,
        };
        std::thread::spawn(move || {
            produce(producer);
            let total = seq.load(Ordering::Acquire);
            window.close(total);
        })
    };

    let job_rx = Arc::new(Mutex::new(job_rx));
    let mut handles: Vec<std::thread::JoinHandle<()>> = Vec::with_capacity(workers);
    for _ in 0..workers {
        let job_rx = Arc::clone(&job_rx);
        let res_tx = res_tx.clone();
        let work = Arc::clone(&work);
        let cancel = cancel.clone();
        let window = Arc::clone(&window);
        handles.push(std::thread::spawn(move || {
            loop {
                let job = {
                    let rx = job_rx.lock().unwrap_or_else(|e| e.into_inner());
                    rx.recv()
                };
                let Ok(job) = job else { return };
                if window.is_stopped() || !cancel.is_current(generation) {
                    if res_tx
                        .send(FileResult {
                            seq: job.seq,
                            path: job.path,
                            items: Vec::new(),
                        })
                        .is_err()
                    {
                        return;
                    }
                    continue;
                }
                match work(&job.path, &cancel, generation) {
                    Ok(items) => {
                        if res_tx
                            .send(FileResult {
                                seq: job.seq,
                                path: job.path,
                                items,
                            })
                            .is_err()
                        {
                            return;
                        }
                    }
                    Err(e) => {
                        window.record_error(e);
                        let _ = res_tx.send(FileResult {
                            seq: job.seq,
                            path: job.path,
                            items: Vec::new(),
                        });
                        return;
                    }
                }
            }
        }));
    }
    drop(res_tx);

    let mut buffer: BTreeMap<u64, FileResult<Item>> = BTreeMap::new();
    let mut next_emit: u64 = 0;
    let mut received: u64 = 0;
    let mut emitted_files: usize = 0;
    let mut stopped = false;

    loop {
        while let Some(result) = buffer.remove(&next_emit) {
            let can_emit = !stopped && !window.is_stopped() && cancel.is_current(generation);
            let seq = result.seq;
            if can_emit {
                let cont = emit(&result.path, result.items);
                emitted_files += 1;
                if !cont {
                    stopped = true;
                    window.request_stop();
                }
            }
            next_emit = seq + 1;
            {
                let mut state = window.state.lock().unwrap_or_else(|e| e.into_inner());
                state.emitted = next_emit;
                drop(state);
                window.changed.notify_all();
            }
            if window.worker_error() {
                stopped = true;
                window.request_stop();
            }
        }
        if let Some(total) = window.closed_total()
            && received >= total
            && buffer.is_empty()
        {
            break;
        }
        match res_rx.recv_timeout(Duration::from_millis(2)) {
            Ok(result) => {
                received += 1;
                buffer.insert(result.seq, result);
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {
                if !cancel.is_current(generation) || window.worker_error() {
                    stopped = true;
                    window.request_stop();
                }
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
        }
    }

    let _ = producer_handle.join();
    for handle in handles {
        let _ = handle.join();
    }
    let dispatched = {
        let state = window.state.lock().unwrap_or_else(|e| e.into_inner());
        state.dispatched as usize
    };
    let cancelled = !cancel.is_current(generation);
    if cancelled {
        cancel.acknowledge();
    }
    let _ = emitted_files;
    let _ = stopped;
    PoolOutcome {
        dispatched,
        error: window.take_error(),
    }
}
