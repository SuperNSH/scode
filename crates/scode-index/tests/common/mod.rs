//! Shared test helpers. Fixture trees live under
//! `$HOME/cache/w5-index-fixtures` (never `/tmp`, per the W5 brief:
//! the VM's `/tmp` is a small tmpfs), falling back to the OS temp dir
//! only when `HOME` is unset.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

static COUNTER: AtomicU64 = AtomicU64::new(0);

/// A self-cleaning temporary directory for one test.
pub struct TestDir {
    path: PathBuf,
}

impl TestDir {
    /// Creates a fresh directory for `label` and cleans it up on drop.
    pub fn new(label: &str) -> Self {
        let n = COUNTER.fetch_add(1, Ordering::Relaxed);
        let base = match std::env::var("HOME") {
            Ok(home) if !home.is_empty() => {
                PathBuf::from(home).join("cache/w5-index-fixtures/tests")
            }
            _ => std::env::temp_dir(),
        };
        let path = base.join(format!("{}-{label}-{n}", std::process::id()));
        let _ = std::fs::remove_dir_all(&path);
        std::fs::create_dir_all(&path).expect("create test dir");
        Self { path }
    }

    /// The directory path.
    #[allow(dead_code)]
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// A not-yet-created subdirectory path (for storage roots).
    pub fn sub(&self, name: &str) -> PathBuf {
        self.path.join(name)
    }
}

impl Drop for TestDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.path);
    }
}

/// Writes `content` to `path`, creating parent directories.
pub fn write(path: &Path, content: &str) {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).expect("create parent dir");
    }
    std::fs::write(path, content).expect("write fixture file");
}

/// Deterministic tiny PRNG (no rand dependency in tests).
#[allow(dead_code)]
pub struct Lcg(pub u64);

#[allow(dead_code)]
impl Lcg {
    /// Next pseudo-random value.
    pub fn next(&mut self) -> u64 {
        self.0 = self
            .0
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        self.0 >> 11
    }
}
