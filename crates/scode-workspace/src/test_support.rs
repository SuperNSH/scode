//! Shared test fixtures: unique directories under the private cache
//! (never the small `/tmp` tmpfs on the dev VM).

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

static COUNTER: AtomicU64 = AtomicU64::new(0);

/// A unique temporary directory, removed on drop.
pub struct TestDir {
    path: PathBuf,
}

impl TestDir {
    /// Creates a fresh directory for `label`.
    pub fn new(label: &str) -> Self {
        let base = test_root();
        let _ = std::fs::create_dir_all(&base);
        let counter = COUNTER.fetch_add(1, Ordering::Relaxed);
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let path = base.join(format!("{label}-{}-{counter}-{nanos}", std::process::id()));
        let _ = std::fs::create_dir_all(&path);
        Self { path }
    }

    /// The directory path.
    #[must_use]
    pub fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for TestDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.path);
    }
}

fn test_root() -> PathBuf {
    if let Some(root) = std::env::var_os("SCODE_WS_TEST_ROOT")
        && !root.is_empty()
    {
        return PathBuf::from(root);
    }
    if let Some(home) = std::env::var_os("HOME")
        && !home.is_empty()
    {
        return PathBuf::from(home).join("cache/w5-workspace-tests");
    }
    std::env::temp_dir().join("scode-workspace-tests")
}
