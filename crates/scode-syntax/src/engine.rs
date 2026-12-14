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
    /// Approximate retained bytes: stored token Vec capacity *
    /// size of one token, plus the batch itself (W8 L2).
    bytes: usize,
    /// Global sequence number of last use (W8 L2: true global LRU;
    /// larger is more recent). Per-document deques stay ordered by
    /// this sequence front-to-back.
    seq: u64,
}

/// Retained bytes of a stored batch: Vec capacity (not just len)
/// times token size, plus the batch struct, saturating (W8 L2).
fn batch_bytes(batch: &TokenBatch) -> usize {
    batch
        .tokens
        .capacity()
        .saturating_mul(std::mem::size_of::<crate::token::EditorToken>())
        .saturating_add(std::mem::size_of::<TokenBatch>())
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
    /// Returns the retained bytes dropped, for engine accounting.
    fn clear_cache(&mut self) -> usize {
        self.cache.clear();
        std::mem::replace(&mut self.cache_bytes, 0)
    }

    /// Drops every entry from a revision other than the given
    /// one. Returns the retained bytes dropped.
    fn purge_stale_revision(&mut self, revision: Revision) -> usize {
        let before = self.cache_bytes;
        let mut kept = 0usize;
        self.cache.retain(|entry| {
            if entry.revision == revision {
                kept = kept.saturating_add(entry.bytes);
                true
            } else {
                false
            }
        });
        self.cache_bytes = kept;
        before.saturating_sub(kept)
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
/// 128 MB in total (true global LRU across documents, W8 L2).
/// Replacing a pooled document (the language change path) drops
/// its cache with the old entry; a reparse advances the revision,
/// so stale-revision entries simply miss and are purged on the
/// next miss for that document. Only complete batches are cached
/// (W8 H3). Idle documents past MAX_IDLE are pruned
/// opportunistically by insert, highlight and document_mut (every call) as well
/// as by explicit prune_idle (W8 L3).
#[derive(Default)]
pub struct HighlightEngine {
    /// Pooled documents by id.
    entries: HashMap<DocId, Entry>,
    /// Running total of per-entry cache_bytes across the pool,
    /// maintained on every cache mutation (W8 L2).
    cached_bytes_total: usize,
    /// Next global LRU sequence number to assign.
    next_seq: u64,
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
        // W8 L3: prune idle-aged documents opportunistically
        // (except the id being replaced, whose old document is
        // returned below rather than dropped by the sweep).
        let now = Instant::now();
        self.prune_idle_at(now, MAX_IDLE, Some(id));
        let entry = Entry {
            doc,
            last_used: now,
            cache: VecDeque::new(),
            cache_bytes: 0,
        };
        match self.entries.insert(id, entry) {
            Some(old) => {
                self.cached_bytes_total = self.cached_bytes_total.saturating_sub(old.cache_bytes);
                Some(old.doc)
            }
            None => None,
        }
    }

    /// Removes and returns the pooled document for `id`.
    pub fn remove(&mut self, id: DocId) -> Option<Document> {
        match self.entries.remove(&id) {
            Some(entry) => {
                self.cached_bytes_total = self.cached_bytes_total.saturating_sub(entry.cache_bytes);
                Some(entry.doc)
            }
            None => None,
        }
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
    /// `reparse` calls). Touches the idle timestamp and sweeps
    /// other idle-aged documents (W10, sparing the requested id). A language
    /// change is not possible through this accessor (a document's
    /// language is fixed at open); replacing the document via
    /// [`HighlightEngine::insert`] drops its cache, and
    /// [`HighlightEngine::invalidate_cache`] clears it in place.
    pub fn document_mut(&mut self, id: DocId) -> Option<&mut Document> {
        // W10 (W9 owner note): like insert/highlight, sweep other
        // idle-aged documents (sparing the requested one) so an
        // edit-only adapter drive still prunes the pool.
        self.prune_idle_at(Instant::now(), MAX_IDLE, Some(id));
        let entry = self.entries.get_mut(&id)?;
        entry.last_used = Instant::now();
        Some(&mut entry.doc)
    }

    /// Highlights a pooled document, serving the token cache on
    /// a `(revision, range)` hit. Unknown documents are
    /// `E_NOT_FOUND`. The caller must have reparsed after any
    /// recorded edits (see `Document::highlight`); batches
    /// computed before a reparse are keyed to the old revision
    /// and are never served afterwards. Only complete batches
    /// are cached (W8 H3), so a hit may be served for any budget.
    pub fn highlight(
        &mut self,
        id: DocId,
        range: ByteRange,
        budget: Duration,
    ) -> ScodeResult<TokenBatch> {
        let now = Instant::now();
        // W8 L3: opportunistic idle prune on the highlight path
        // (insert sweeps too). The pool is small, so the scan is
        // cheap; the requested document is spared (it is touched).
        self.prune_idle_at(now, MAX_IDLE, Some(id));
        // Allocate the LRU sequence before borrowing the entry.
        let seq = self.next_seq;
        self.next_seq = self.next_seq.wrapping_add(1);
        let outcome = {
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
                // LRU refresh: newest seq, move the hit to the back.
                // Only complete batches are ever cached (below), so
                // a hit always serves a complete batch.
                if let Some(mut hit) = entry.cache.remove(position) {
                    hit.seq = seq;
                    let batch = hit.batch.clone();
                    entry.cache.push_back(hit);
                    return Ok(batch);
                }
            }
            let batch = entry.doc.highlight(range, budget);
            // Purge entries from older revisions on any miss.
            let mut removed = entry.purge_stale_revision(revision);
            let mut added = 0usize;
            // W8 H3: never cache an incomplete batch -- a later
            // call with a larger budget must recompute, not be
            // served the truncated result.
            if batch.complete {
                let stored = batch.clone();
                let bytes = batch_bytes(&stored);
                added = bytes;
                entry.cache_bytes = entry.cache_bytes.saturating_add(bytes);
                entry.cache.push_back(CacheEntry {
                    revision,
                    range,
                    batch: stored,
                    bytes,
                    seq,
                });
                while entry.cache_bytes > MAX_PER_DOC_CACHE_BYTES {
                    let Some(evicted) = entry.cache.pop_front() else {
                        break;
                    };
                    entry.cache_bytes = entry.cache_bytes.saturating_sub(evicted.bytes);
                    removed = removed.saturating_add(evicted.bytes);
                }
            }
            (batch, added, removed)
        };
        let (batch, added, removed) = outcome;
        self.cached_bytes_total = self
            .cached_bytes_total
            .saturating_add(added)
            .saturating_sub(removed);
        self.enforce_total_limit();
        Ok(batch)
    }

    /// Drops one document's token cache. Returns false when the
    /// document is not pooled.
    pub fn invalidate_cache(&mut self, id: DocId) -> bool {
        let removed = self.entries.get_mut(&id).map(|entry| entry.clear_cache());
        match removed {
            Some(bytes) => {
                self.cached_bytes_total = self.cached_bytes_total.saturating_sub(bytes);
                true
            }
            None => false,
        }
    }

    /// Total retained cache bytes (capacity-based) across pooled documents
    /// (running counter maintained on every cache mutation, W8 L2).
    #[must_use]
    pub fn total_cache_bytes(&self) -> usize {
        self.cached_bytes_total
    }

    /// Evicts documents idle longer than `max_idle` (the 60 s
    /// pool rule: call with [`MAX_IDLE`]). Returns how many
    /// documents were removed. Caller-driven: no background
    /// thread exists in this synchronous design.
    pub fn prune_idle(&mut self, max_idle: Duration) -> usize {
        self.prune_idle_at(Instant::now(), max_idle, None)
    }

    /// Prunes documents idle longer than max_idle at `now`
    /// (optionally sparing one id). Returns how many were removed
    /// and keeps the running cache-byte total in step.
    fn prune_idle_at(&mut self, now: Instant, max_idle: Duration, except: Option<DocId>) -> usize {
        let expired: Vec<DocId> = self
            .entries
            .iter()
            .filter(|(id, entry)| {
                Some(**id) != except
                    && now
                        .checked_duration_since(entry.last_used)
                        .unwrap_or_default()
                        > max_idle
            })
            .map(|(id, _)| *id)
            .collect();
        let mut removed = 0usize;
        for id in expired {
            if let Some(entry) = self.entries.remove(&id) {
                self.cached_bytes_total = self.cached_bytes_total.saturating_sub(entry.cache_bytes);
                removed += 1;
            }
        }
        removed
    }

    /// Enforces the 128 MB total cap by evicting the globally
    /// least-recently-used entry (smallest last-use sequence; each
    /// per-document deque is seq-ordered, so its front is that
    /// document oldest entry) until the total fits (W8 L2).
    fn enforce_total_limit(&mut self) {
        while self.cached_bytes_total > MAX_TOTAL_CACHE_BYTES {
            let donor = self
                .entries
                .iter()
                .filter_map(|(id, entry)| entry.cache.front().map(|front| (*id, front.seq)))
                .min_by_key(|(_, seq)| *seq)
                .map(|(id, _)| id);
            let Some(donor) = donor else { break };
            let evicted_bytes = {
                match self.entries.get_mut(&donor) {
                    Some(entry) => entry.cache.pop_front().map(|evicted| {
                        entry.cache_bytes = entry.cache_bytes.saturating_sub(evicted.bytes);
                        evicted.bytes
                    }),
                    None => None,
                }
            };
            let Some(bytes) = evicted_bytes else { break };
            self.cached_bytes_total = self.cached_bytes_total.saturating_sub(bytes);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pack::Registry;

    fn engine_with_doc() -> (HighlightEngine, DocId) {
        // Real-document pool mechanics are covered by real_doc()
        // below (grammar borrowed from the dev-dependency builtin
        // spec) and by scode-languages' acceptance tests. Here we
        // cover the empty-engine paths.
        let _ = Registry::new();
        (HighlightEngine::new(), DocId::new(1))
    }

    fn real_doc(text: &str) -> Document {
        // The dev-dependency copy of this crate (via scode-languages)
        // is a distinct build from the crate under test, so its
        // Registry/Pack types do not unify with the local ones; but
        // its builtin PackSpec carries a tree_sitter::Language (a
        // shared dependency build), which the local Pack::compile
        // accepts. Build a local pack from that grammar.
        use crate::pack::PackSpec;
        let foreign = scode_languages::builtin_packs().unwrap();
        let foreign = &foreign[0];
        let spec = PackSpec {
            id: "rust-test".to_string(),
            extensions: Vec::new(),
            filenames: Vec::new(),
            line_comment: foreign.line_comment.clone(),
            block_comment: foreign.block_comment.clone(),
            grammar: foreign.grammar.clone(),
            highlights_query: foreign.highlights_query.clone(),
            folds_query: foreign.folds_query.clone(),
            brackets_query: foreign.brackets_query.clone(),
            lsp_recipe: None,
        };
        let (pack, warnings) = crate::pack::Pack::compile(spec).unwrap();
        assert!(warnings.is_empty(), "{warnings:?}");
        let mut registry = Registry::new();
        registry.register(pack).unwrap();
        let rust = registry.by_name("rust-test").unwrap();
        Document::open(&registry, rust, text).unwrap()
    }

    #[test]
    fn l3_insert_and_highlight_prune_idle_docs_opportunistically() {
        // Insert path: an entry aged past MAX_IDLE is pruned by a
        // later insert, without an explicit prune_idle call.
        let mut engine = HighlightEngine::new();
        let old = DocId::new(21);
        let new = DocId::new(22);
        engine.insert(old, real_doc("fn a() { 1 }\n"));
        engine.entries.get_mut(&old).unwrap().last_used = Instant::now() - Duration::from_secs(61);
        engine.insert(new, real_doc("fn b() { 2 }\n"));
        assert!(!engine.contains(old), "insert must prune idle-aged docs");
        assert!(engine.contains(new));
        // Highlight path: serving a fresh doc prunes other aged docs.
        let mut engine = HighlightEngine::new();
        let aged = DocId::new(23);
        let live = DocId::new(24);
        engine.insert(aged, real_doc("fn a() { 1 }\n"));
        engine.insert(live, real_doc("fn b() { 2 }\n"));
        engine.entries.get_mut(&aged).unwrap().last_used = Instant::now() - Duration::from_secs(61);
        let batch = engine
            .highlight(
                live,
                ByteRange { start: 0, end: 13 },
                Duration::from_secs(1),
            )
            .unwrap();
        assert!(batch.complete);
        assert!(
            !engine.contains(aged),
            "highlight must prune idle-aged docs"
        );
        assert!(engine.contains(live));
    }

    #[test]
    fn l2_global_eviction_evicts_oldest_entry_not_largest_cache() {
        fn fake_entry(doc: Document, bytes: usize, seq: u64) -> Entry {
            let mut cache = VecDeque::new();
            cache.push_back(CacheEntry {
                revision: Revision::ZERO,
                range: ByteRange { start: 0, end: 0 },
                batch: TokenBatch {
                    tokens: Vec::new(),
                    complete: true,
                    next_from: 0,
                },
                bytes,
                seq,
            });
            Entry {
                doc,
                last_used: Instant::now(),
                cache,
                cache_bytes: bytes,
            }
        }
        let mut engine = HighlightEngine::new();
        let oldest = DocId::new(31);
        let biggest = DocId::new(32);
        engine.entries.insert(
            oldest,
            fake_entry(real_doc("fn a() { 1 }\n"), 10 * 1024 * 1024, 1),
        );
        engine.entries.insert(
            biggest,
            fake_entry(real_doc("fn b() { 2 }\n"), 120 * 1024 * 1024, 2),
        );
        engine.cached_bytes_total = 130 * 1024 * 1024;
        assert_eq!(engine.total_cache_bytes(), 130 * 1024 * 1024);
        engine.enforce_total_limit();
        // Global LRU evicts the 10 MB oldest entry and keeps the
        // 120 MB recent one; largest-first (pre-fix) evicted the 120 MB.
        assert_eq!(engine.total_cache_bytes(), 120 * 1024 * 1024);
        assert_eq!(engine.entries.get(&biggest).unwrap().cache.len(), 1);
        assert_eq!(engine.entries.get(&oldest).unwrap().cache.len(), 0);
        // Running counter stays in step with the per-entry sums.
        let summed: usize = engine.entries.values().map(|e| e.cache_bytes).sum();
        assert_eq!(engine.total_cache_bytes(), summed);
    }

    #[test]
    fn l2_batch_bytes_counts_capacity_not_just_len() {
        use crate::token::{EditorToken, TokenKind};
        let mut tokens = Vec::with_capacity(100);
        tokens.push(EditorToken {
            range: ByteRange { start: 0, end: 1 },
            kind: TokenKind::Keyword,
        });
        let batch = TokenBatch {
            tokens,
            complete: true,
            next_from: 0,
        };
        assert_eq!(
            batch_bytes(&batch),
            100 * std::mem::size_of::<EditorToken>() + std::mem::size_of::<TokenBatch>()
        );
    }
    #[test]
    fn w10_document_mut_prunes_idle_docs_opportunistically() {
        // Owner note from W9 review: document_mut touches the
        // requested document, so like insert/highlight it must
        // sweep other idle-aged documents (sparing the requested).
        let mut engine = HighlightEngine::new();
        let aged = DocId::new(41);
        let live = DocId::new(42);
        engine.insert(aged, real_doc("fn a() { 1 }\n"));
        engine.insert(live, real_doc("fn b() { 2 }\n"));
        engine.entries.get_mut(&aged).unwrap().last_used = Instant::now() - Duration::from_secs(61);
        let touched = engine.document_mut(live).unwrap();
        assert_eq!(touched.len_bytes(), 13);
        assert!(
            !engine.contains(aged),
            "document_mut must prune idle-aged docs"
        );
        assert!(engine.contains(live));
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
