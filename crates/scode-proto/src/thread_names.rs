//! Test observability for named worker threads.
//!
//! Threads started through [`spawn_named`] record their name so tests can assert
//! that a worker was started under its intended name without racing the thread's
//! lifetime in `/proc` (a short-lived builder can exit before a loaded test thread
//! ever reads `comm`). The record is bounded and cleared by [`reset`].

use std::sync::Mutex;

static SPAWNED: Mutex<Vec<&'static str>> = Mutex::new(Vec::new());

const CAP: usize = 1024;

/// Spawns `f` on a thread named `name`, recording the name for [`spawned`].
pub fn spawn_named<T, F>(name: &'static str, f: F) -> std::io::Result<std::thread::JoinHandle<T>>
where
    F: FnOnce() -> T + Send + 'static,
    T: Send + 'static,
{
    if let Ok(mut names) = SPAWNED.lock()
        && names.len() < CAP
    {
        names.push(name);
    }
    std::thread::Builder::new().name(name.to_string()).spawn(f)
}

/// Every name handed to [`spawn_named`] since the last [`reset`], in spawn order.
#[must_use]
pub fn spawned() -> Vec<&'static str> {
    SPAWNED
        .lock()
        .map(|names| names.clone())
        .unwrap_or_default()
}

/// Clears the record.
pub fn reset() {
    if let Ok(mut names) = SPAWNED.lock() {
        names.clear();
    }
}
