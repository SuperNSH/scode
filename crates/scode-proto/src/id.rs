//! Stable identifiers and revision counters.
//!
//! These are plain `Copy` newtypes so they can cross the TSX/Rust,
//! LSP and search boundaries without allocation. `Revision` is
//! monotonic per document: every applied delta advances it (see
//! `crate::DocDelta::validate_monotonic`).

use serde::{Deserialize, Serialize};
use std::fmt;

/// Identifier of a document known to the editor/mirror.
#[derive(
    Copy, Clone, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize,
)]
pub struct DocId(
    /// Underlying document number.
    pub u32,
);

impl DocId {
    /// Creates a document identifier from its underlying number.
    #[must_use]
    #[inline]
    pub const fn new(value: u32) -> Self {
        Self(value)
    }

    /// Returns the underlying document number.
    #[must_use]
    #[inline]
    pub const fn as_u32(self) -> u32 {
        self.0
    }
}

impl fmt::Display for DocId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "doc:{}", self.0)
    }
}

impl From<u32> for DocId {
    fn from(value: u32) -> Self {
        Self(value)
    }
}

/// Monotonic per-document revision counter.
///
/// `Revision::ZERO` is the revision of a freshly opened, unedited
/// document. Each mirror change advances the revision exactly once
/// (`docs/prd/030-architecture.md` §4, §12 invariant 2).
#[derive(
    Copy, Clone, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize,
)]
pub struct Revision(
    /// Underlying revision number.
    pub u64,
);

impl Revision {
    /// The initial revision of a document.
    pub const ZERO: Self = Self(0);

    /// Creates a revision from its underlying number.
    #[must_use]
    #[inline]
    pub const fn new(value: u64) -> Self {
        Self(value)
    }

    /// Returns the next revision.
    ///
    /// Wraps at `u64::MAX`; callers must resync a document long
    /// before it approaches that bound.
    #[must_use]
    #[inline]
    pub const fn next(self) -> Self {
        Self(self.0.wrapping_add(1))
    }

    /// Returns the underlying revision number.
    #[must_use]
    #[inline]
    pub const fn as_u64(self) -> u64 {
        self.0
    }

    /// Returns `true` when `self` is strictly newer than `other`.
    #[must_use]
    #[inline]
    pub const fn is_newer_than(self, other: Self) -> bool {
        self.0 > other.0
    }
}

impl fmt::Display for Revision {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "r{}", self.0)
    }
}

impl From<u64> for Revision {
    fn from(value: u64) -> Self {
        Self(value)
    }
}

/// Identifier of an outstanding editor/LSP request.
///
/// Every async result carries a request id (with a revision), so
/// stale results can be dropped at the engine-thread handoff
/// (`docs/prd/030-architecture.md` §2, §6).
#[derive(
    Copy, Clone, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize,
)]
pub struct RequestId(
    /// Underlying request number.
    pub u64,
);

impl RequestId {
    /// Creates a request identifier from its underlying number.
    #[must_use]
    #[inline]
    pub const fn new(value: u64) -> Self {
        Self(value)
    }

    /// Returns the next request identifier.
    ///
    /// Wraps at `u64::MAX`.
    #[must_use]
    #[inline]
    pub const fn next(self) -> Self {
        Self(self.0.wrapping_add(1))
    }

    /// Returns the underlying request number.
    #[must_use]
    #[inline]
    pub const fn as_u64(self) -> u64 {
        self.0
    }
}

impl fmt::Display for RequestId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "req:{}", self.0)
    }
}

impl From<u64> for RequestId {
    fn from(value: u64) -> Self {
        Self(value)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn doc_id_display_and_accessors() {
        let id = DocId(42);
        assert_eq!(id.to_string(), "doc:42");
        assert_eq!(id.as_u32(), 42);
        assert_eq!(DocId::new(42), id);
        assert_eq!(DocId::from(42), id);
        assert_eq!(DocId::default(), DocId(0));
    }

    #[test]
    fn revision_zero_next_and_ordering() {
        assert_eq!(Revision::ZERO.as_u64(), 0);
        assert_eq!(Revision::ZERO.to_string(), "r0");
        assert_eq!(Revision::ZERO.next(), Revision(1));
        assert!(Revision(2).is_newer_than(Revision(1)));
        assert!(!Revision(1).is_newer_than(Revision(1)));
        assert!(!Revision(1).is_newer_than(Revision(2)));
        assert_eq!(Revision(7).to_string(), "r7");
    }

    #[test]
    fn revision_next_at_max_wraps_without_panicking() {
        assert_eq!(Revision(u64::MAX).next(), Revision(0));
    }

    #[test]
    fn request_id_next_display_and_accessors() {
        let id = RequestId(9);
        assert_eq!(id.to_string(), "req:9");
        assert_eq!(id.as_u64(), 9);
        assert_eq!(id.next(), RequestId(10));
        assert_eq!(RequestId(u64::MAX).next(), RequestId(0));
    }

    #[test]
    fn ids_are_ordered_and_hashable() {
        use std::collections::HashSet;
        let mut set = HashSet::new();
        set.insert(DocId(1));
        set.insert(DocId(1));
        set.insert(DocId(2));
        assert_eq!(set.len(), 2);
        assert!(DocId(1) < DocId(2));
        assert!(Revision(1) < Revision(2));
        assert!(RequestId(1) < RequestId(2));
    }

    #[test]
    fn ids_round_trip_through_json_numbers() {
        assert_eq!(serde_json::to_string(&DocId(3)).unwrap(), "3");
        assert_eq!(serde_json::from_str::<Revision>("5").unwrap(), Revision(5));
        assert_eq!(
            serde_json::from_str::<RequestId>("6").unwrap(),
            RequestId(6)
        );
    }
}
