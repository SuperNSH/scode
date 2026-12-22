//! Generation-based cancellation token (`SearchCancel.tla`:
//! `Cancel` / `DropStale` / `Ack`).
//!
//! A token starts at generation 0. [`CancelToken::cancel`] flips the
//! cancelled flag and bumps the generation exactly once; later calls
//! are no-ops returning the current generation. Search workers tag
//! work with the generation they started in and drop it when
//! [`CancelToken::is_current`] turns false, which is how stale
//! results are prevented from reaching a sink after a cancel.
//! Checks are two atomic loads and never allocate.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

/// Shared cancellation state behind a [`CancelToken`].
#[derive(Debug)]
pub struct CancelState {
    cancelled: AtomicBool,
    generation: AtomicU64,
    acknowledged: AtomicBool,
}

/// Cancellation token for one search (or a family of child searches).
///
/// Cloning is cheap (one `Arc` bump) and all clones share state:
/// cancelling any clone cancels all of them. [`child`](Self::child)
/// is therefore an alias for [`clone`](Self::clone) — a child token
/// scopes *when* a caller checks the token, not a separate subtree
/// of cancellation. That matches the single-generation model in
/// `SearchCancel.tla`.
#[derive(Debug, Clone)]
pub struct CancelToken {
    state: Arc<CancelState>,
}

impl Default for CancelToken {
    fn default() -> Self {
        Self::new()
    }
}

impl CancelToken {
    /// Creates a fresh token at generation 0, not cancelled.
    #[must_use]
    pub fn new() -> Self {
        Self {
            state: Arc::new(CancelState {
                cancelled: AtomicBool::new(false),
                generation: AtomicU64::new(0),
                acknowledged: AtomicBool::new(false),
            }),
        }
    }

    /// Creates a token from shared state (advanced callers that
    /// already own a [`CancelState`] lifecycle).
    #[must_use]
    pub fn from_state(state: Arc<CancelState>) -> Self {
        Self { state }
    }

    /// Cancels the token and bumps the generation. Returns the
    /// generation after the call. Idempotent: only the first call
    /// changes state, so racing `Esc` handlers cannot skip
    /// generations or overflow the counter by repeated calls.
    pub fn cancel(&self) -> u64 {
        if self.state.cancelled.swap(true, Ordering::AcqRel) {
            // Loser path (W9 L1): the winner may not have bumped the
            // generation yet, so reading it once could return the
            // stale 0. Spin until the winner's fetch_add lands.
            while self.state.generation.load(Ordering::Acquire) == 0 {
                std::hint::spin_loop();
            }
            return self.state.generation.load(Ordering::Acquire);
        }
        self.state.generation.fetch_add(1, Ordering::AcqRel) + 1
    }

    /// Records that the dispatcher has acknowledged cancellation:
    /// it has stopped emitting and joined its workers
    /// (`SearchCancel.tla` `Ack`). Search entry points call this on
    /// their cancel path before returning. Crate-private (W9 L3):
    /// callers must not be able to forge an acknowledgement.
    pub(crate) fn acknowledge(&self) {
        self.state.acknowledged.store(true, Ordering::Release);
    }

    /// Whether cancellation has been acknowledged (the
    /// crate-internal `acknowledge` records it).
    #[must_use]
    pub fn is_acknowledged(&self) -> bool {
        self.state.acknowledged.load(Ordering::Acquire)
    }

    /// Whether [`cancel`](Self::cancel) has been called.
    #[must_use]
    #[inline]
    pub fn is_cancelled(&self) -> bool {
        self.state.cancelled.load(Ordering::Acquire)
    }

    /// Current generation. Bumped exactly once, by the first
    /// [`cancel`](Self::cancel).
    #[must_use]
    #[inline]
    pub fn generation(&self) -> u64 {
        self.state.generation.load(Ordering::Acquire)
    }

    /// Whether `generation` is still the live generation and the
    /// token has not been cancelled. This is the `DropStale` guard:
    /// results tagged with any other generation must be dropped.
    #[must_use]
    #[inline]
    pub fn is_current(&self, generation: u64) -> bool {
        !self.is_cancelled() && self.generation() == generation
    }

    /// A child token sharing this token's state (see the type docs).
    #[must_use]
    pub fn child(&self) -> Self {
        self.clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cancel_bumps_generation_once() {
        let token = CancelToken::new();
        assert_eq!(token.generation(), 0);
        assert!(!token.is_cancelled());
        assert!(token.is_current(0));
        assert_eq!(token.cancel(), 1);
        assert!(token.is_cancelled());
        assert!(!token.is_current(0));
        assert!(!token.is_current(1));
        assert_eq!(token.cancel(), 1, "second cancel is a no-op");
        assert_eq!(token.generation(), 1);
    }

    #[test]
    fn child_shares_state() {
        let parent = CancelToken::new();
        let child = parent.child();
        child.cancel();
        assert!(parent.is_cancelled());
        assert_eq!(parent.generation(), 1);
    }

    #[test]
    fn acknowledge_is_sticky() {
        let token = CancelToken::new();
        assert!(!token.is_acknowledged());
        token.acknowledge();
        assert!(token.is_acknowledged());
    }
}
