//! Highlight engine: a per-document pool with a bounded token
//! cache. Synchronous and single-threaded: NSH calls it off the
//! engine thread, and no locking is needed inside.

use crate::document::Document;
use crate::token::TokenBatch;
use scode_proto::{ByteRange, DocId, ErrorCode, Revision, ScodeError, ScodeResult};
use std::collections::{HashMap, VecDeque};
use std::time::{Duration, Instant};

/// Per-document token-cache byte cap (docs/prd/050 section 4).
pub const MAX_PER_DOC_CACHE_BYTES: usize = 8 * 1024 * 1024;

/// Total token-cache byte cap across all documents.
pub const MAX_TOTAL_CACHE_BYTES: usize = 128 * 1024 * 1024;

/// Idle time after which pooled documents are pruned by
/// [`HighlightEngine::prune_idle`] (050 section 4: 60 seconds).
pub const MAX_IDLE: Duration = Duration::from_secs(60);

/// One cached token batch, keyed by document revision and range.
#[derive(Clone, Debug)]
struct CacheEntry {
    /// Revision the batch was computed at.
    revision: Revision,
    /// Requested byte range.
    range: ByteRange,
    /// The batch (cloned out on hits; batches are value data).
    batch: TokenBatch,
    /// Approximate retained bytes (tokens * size of one token).
    bytes: usize,
}

/// tokens * size of EditorToken, saturating.
fn batch_bytes(tokens: usize) -> usize {
    tokens.saturating_mul(std::mem::size_of::<crate::token::EditorToken>())
}

/// One pooled document and its cache (front = least recently used).
struct Entry {
    /// The pooled document.
    doc: Document,
    /// Last access time (monotonic).
    last_used: Instant,
    /// LRU-ordered cache entries.
    cache: VecDeque<CacheEntry>,
    /// Sum of entry bytes currently retained for this document.
    cache_bytes: usize,
}

impl Entry {
    /// Drops every cached entry (language change, explicit
    /// invalidation, or a revision advance observed on insert).
    fn clear_cache(&mut self) {
        self.cache.clear();
        self.cache_bytes = 0;
    }
}

/// `E_NOT_FOUND` for an unknown pooled document (cold).
#[cold]
fn unknown_doc_err(id: DocId) -> ScodeError {
    ScodeError::new(
        ErrorCode::NotFound,
        format!("no pooled document {id} in highlight engine"),
    )
}

/// Pool of documents with per-document token caches keyed by
/// `(Revision, ByteRange)`, LRU-bounded to 8 MB per document and
/// 128 MB in total. Replacing a pooled document (the language
/// change path) drops its cache with the old entry; a reparse
/// advances the revision, so stale-revision entries simply miss
/// and are purged on the next insert for that document.
#[derive(Default)]
pub struct HighlightEngine {
    /// Pooled documents by id.
    entries: HashMap<DocId, Entry>,
}

impl HighlightEngine {
    /// Creates an empty engine.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Inserts (or replaces) the pooled document for `id`,
    /// returning any replaced document. Replacement starts with
    /// an empty token cache: this is the language-change path.
    pub fn insert(&mut self, id: DocId, doc: Document) -> Option<Document> {
        let entry = Entry {
            doc,
            last_used: Instant::now(),
            cache: VecDeque::new(),
            cache_bytes: 0,
        };
        self.entries.insert(id, entry).map(|old| old.doc)
    }

    /// Removes and returns the pooled document for `id`.
    pub fn remove(&mut self, id: DocId) -> Option<Document> {
        self.entries.remove(&id).map(|entry| entry.doc)
    }

    /// Whether a document is pooled under `id`.
    #[must_use]
    #[inline]
    pub fn contains(&self, id: DocId) -> bool {
        self.entries.contains_key(&id)
    }

    /// Number of pooled documents.
    #[must_use]
    #[inline]
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Whether no document is pooled.
    #[must_use]
    #[inline]
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Shared access to a pooled document.
    #[must_use]
    pub fn document(&self, id: DocId) -> Option<&Document> {
        self.entries.get(&id).map(|entry| &entry.doc)
    }

    /// Mutable access to a pooled document (for `edited` /
    /// `reparse` calls). Touches the idle timestamp. A language
    /// change is not possible through this accessor (a document's
    /// language is fixed at open); replacing the document via
    /// [`HighlightEngine::insert`] drops its cache, and
    /// [`HighlightEngine::invalidate_cache`] clears it in place.
    pub fn document_mut(&mut self, id: DocId) -> Option<&mut Document> {
        let entry = self.entries.get_mut(&id)?;
        entry.last_used = Instant::now();
        Some(&mut entry.doc)
    }

    /// Highlights a pooled document, serving the token cache on
    /// a `(revision, range)` hit. Unknown documents are
    /// `E_NOT_FOUND`. The caller must have reparsed after any
    /// recorded edits (see `Document::highlight`); batches
    /// computed before a reparse are keyed to the old revision
    /// and are never served afterwards.
    pub fn highlight(
        &mut self,
        id: DocId,
        range: ByteRange,
        budget: Duration,
    ) -> ScodeResult<TokenBatch> {
        let now = Instant::now();
        let entry = self
            .entries
            .get_mut(&id)
            .ok_or_else(|| unknown_doc_err(id))?;
        entry.last_used = now;
        let revision = entry.doc.revision();
        if let Some(position) = entry
            .cache
            .iter()
            .rposition(|e| e.revision == revision && e.range == range)
        {
            // LRU refresh: move the hit to the back.
            if let Some(hit) = entry.cache.remove(position) {
                let batch = hit.batch.clone();
                entry.cache.push_back(hit);
                return Ok(batch);
            }
        }
        let batch = entry.doc.highlight(range, budget);
        // Purge entries from older revisions before inserting.
        if entry.cache.iter().any(|e| e.revision != revision) {
            let mut bytes = 0usize;
            entry.cache.retain(|e| {
                if e.revision == revision {
                    bytes = bytes.saturating_add(e.bytes);
                    true
                } else {
                    false
                }
            });
            entry.cache_bytes = bytes;
        }
        let bytes = batch_bytes(batch.tokens.len());
        entry.cache_bytes = entry.cache_bytes.saturating_add(bytes);
        entry.cache.push_back(CacheEntry {
            revision,
            range,
            batch: batch.clone(),
            bytes,
        });
        while entry.cache_bytes > MAX_PER_DOC_CACHE_BYTES {
            let Some(evicted) = entry.cache.pop_front() else {
                break;
            };
            entry.cache_bytes = entry.cache_bytes.saturating_sub(evicted.bytes);
        }
        self.enforce_total_limit();
        Ok(batch)
    }

    /// Drops one document's token cache. Returns false when the
    /// document is not pooled.
    pub fn invalidate_cache(&mut self, id: DocId) -> bool {
        match self.entries.get_mut(&id) {
            Some(entry) => {
                entry.clear_cache();
                true
            }
            None => false,
        }
    }

    /// Total approximate cache bytes across pooled documents.
    #[must_use]
    pub fn total_cache_bytes(&self) -> usize {
        self.entries
            .values()
            .map(|entry| entry.cache_bytes)
            .fold(0usize, usize::saturating_add)
    }

    /// Evicts documents idle longer than `max_idle` (the 60 s
    /// pool rule: call with [`MAX_IDLE`]). Returns how many
    /// documents were removed. Caller-driven: no background
    /// thread exists in this synchronous design.
    pub fn prune_idle(&mut self, max_idle: Duration) -> usize {
        let now = Instant::now();
        let before = self.entries.len();
        self.entries.retain(|_, entry| {
            now.checked_duration_since(entry.last_used)
                .unwrap_or_default()
                <= max_idle
        });
        before - self.entries.len()
    }

    /// Enforces the 128 MB total cap by evicting the
    /// least-recently-used entry of the largest per-document
    /// cache until the total fits (per-doc LRU order is strict;
    /// the global pick is the largest cache, a deterministic
    /// approximation documented here rather than hidden).
    fn enforce_total_limit(&mut self) {
        while self.total_cache_bytes() > MAX_TOTAL_CACHE_BYTES {
            let donor = self
                .entries
                .iter()
                .filter(|(_, entry)| !entry.cache.is_empty())
                .max_by_key(|(_, entry)| entry.cache_bytes)
                .map(|(id, _)| *id);
            let Some(donor) = donor else { break };
            let Some(entry) = self.entries.get_mut(&donor) else {
                break;
            };
            let Some(evicted) = entry.cache.pop_front() else {
                break;
            };
            entry.cache_bytes = entry.cache_bytes.saturating_sub(evicted.bytes);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pack::Registry;

    fn engine_with_doc() -> (HighlightEngine, DocId) {
        // No grammar is available inside this crate's unit tests
        // without the dev-dependency on scode-languages, which is
        // wired for benches; the pool mechanics that need a real
        // document are covered by scode-languages' acceptance
        // tests. Here we cover the empty-engine paths.
        let _ = Registry::new();
        (HighlightEngine::new(), DocId::new(1))
    }

    #[test]
    fn empty_engine_paths() {
        let (mut engine, id) = engine_with_doc();
        assert!(engine.is_empty());
        assert_eq!(engine.len(), 0);
        assert!(!engine.contains(id));
        assert!(engine.document(id).is_none());
        assert!(engine.document_mut(id).is_none());
        assert!(!engine.invalidate_cache(id));
        assert_eq!(engine.total_cache_bytes(), 0);
        assert_eq!(engine.prune_idle(MAX_IDLE), 0);
        let range = ByteRange { start: 0, end: 0 };
        let err = engine
            .highlight(id, range, Duration::from_millis(1))
            .unwrap_err();
        assert_eq!(err.code, ErrorCode::NotFound);
        assert_eq!(MAX_PER_DOC_CACHE_BYTES, 8 * 1024 * 1024);
        assert_eq!(MAX_TOTAL_CACHE_BYTES, 128 * 1024 * 1024);
        assert_eq!(MAX_IDLE, Duration::from_secs(60));
    }
}
