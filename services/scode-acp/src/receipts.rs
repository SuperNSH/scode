//! Consent receipts: one per accepted `open`, kept in memory (≤ [`CAP`]), listed by `status`,
//! cleared by `close`.
//!
//! The host decides trust (`scode-workspace::trust::TrustStore`); the service only refuses an
//! `open` without the explicit `trusted` flag and records what it was told.

use serde::{Deserialize, Serialize};

/// Most receipts kept.
pub const CAP: usize = 64;

/// What the host consented to when it opened a workspace with an agent CLI.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Receipt {
    /// Canonical workspace root.
    pub workspace: String,
    /// Agent command.
    pub command: String,
    /// Agent arguments.
    pub args: Vec<String>,
    /// Wall clock, ms since the Unix epoch.
    pub at_ms: u128,
}

/// Ring of the last [`CAP`] receipts.
#[derive(Debug, Default, Serialize, Deserialize)]
pub struct Receipts {
    entries: Vec<Receipt>,
}

impl Receipts {
    /// Empty ring.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            entries: Vec::new(),
        }
    }

    /// Records a receipt, dropping the oldest past [`CAP`].
    pub fn push(&mut self, receipt: Receipt) {
        if self.entries.len() >= CAP {
            self.entries.remove(0);
        }
        self.entries.push(receipt);
    }

    /// Oldest first.
    #[must_use]
    pub fn list(&self) -> &[Receipt] {
        &self.entries
    }

    /// Number held.
    #[must_use]
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Whether empty.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Drops every receipt.
    pub fn clear(&mut self) {
        self.entries.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ring_keeps_the_last_cap() {
        let mut receipts = Receipts::new();
        for i in 0..(CAP + 10) {
            receipts.push(Receipt {
                workspace: format!("/ws/{i}"),
                command: "agent".into(),
                args: Vec::new(),
                at_ms: i as u128,
            });
        }
        assert_eq!(receipts.len(), CAP);
        assert_eq!(receipts.list()[0].workspace, "/ws/10");
        receipts.clear();
        assert!(receipts.is_empty());
    }
}
