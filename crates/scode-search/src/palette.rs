//! Palette/command fuzzy matching (PRD 010 F-03: fuzzy over >= 100
//! commands, <= 16 ms per keystroke at 10k entries).
//!
//! This is an in-crate original scorer (MIT): each query token must
//! be a subsequence of the candidate, matched greedily left to
//! right with `memchr` jumps between successive query bytes instead
//! of a byte-at-a-time scan. Smart case per token: a token with an
//! uppercase ASCII letter matches case-sensitively, otherwise
//! ASCII-case-insensitively. Bonuses for word-boundary and
//! camelCase starts, consecutive runs, and a hit at the start of
//! the string; a small length penalty keeps short names above long
//! ones at equal match quality.
//!
//! `scode-index` has an equivalent path scorer, but it is
//! `pub(crate)` to that crate (verified in
//! `crates/scode-index/src/scorer.rs`), so it cannot be reused here
//! without widening another crate's API — out of this brief's
//! scope. This scorer therefore re-derives the same shape for
//! command strings instead of depending on nucleo (M2).

/// A matcher over a fixed set of candidate strings (commands,
/// palette entries). Candidates are owned (boxed) at construction;
/// matching borrows them and allocates only the result vector.
#[derive(Debug, Clone)]
pub struct PaletteMatcher {
    items: Vec<Box<str>>,
}

impl PaletteMatcher {
    /// Creates a matcher over `items`. Order is preserved; result
    /// ties break toward earlier indices.
    #[must_use]
    pub fn new(items: &[&str]) -> Self {
        Self {
            items: items.iter().map(|s| (*s).into()).collect(),
        }
    }

    /// Number of candidates.
    #[must_use]
    pub fn len(&self) -> usize {
        self.items.len()
    }

    /// Whether there are no candidates.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    /// Scores every candidate against `query` and returns up to
    /// `limit` `(index, score)` pairs, best first (ties: lower
    /// index first). `limit == 0` returns an empty vector. An
    /// empty/whitespace query matches everything with score 1.0
    /// (palette shows the full list), truncated to `limit` in
    /// index order.
    #[must_use]
    pub fn match_query(&self, query: &str, limit: usize) -> Vec<(usize, f32)> {
        if limit == 0 {
            return Vec::new();
        }
        let mut out: Vec<(usize, f32)> = Vec::new();
        if query.trim().is_empty() {
            for (i, _) in self.items.iter().enumerate().take(limit) {
                out.push((i, 1.0));
            }
            return out;
        }
        for (i, item) in self.items.iter().enumerate() {
            if let Some(score) = score_item(item.as_bytes(), query) {
                out.push((i, score));
            }
        }
        out.sort_by(|a, b| b.1.total_cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
        out.truncate(limit);
        out
    }
}

/// Score one candidate against a whitespace-tokenised query.
/// Returns `None` when any token is not a subsequence.
fn score_item(item: &[u8], query: &str) -> Option<f32> {
    let mut total = 0.0f32;
    let mut any = false;
    for token in query.split_ascii_whitespace() {
        any = true;
        total += score_token(item, token.as_bytes())?;
    }
    if !any {
        return Some(1.0);
    }
    Some(total.max(0.1))
}

fn score_token(item: &[u8], token: &[u8]) -> Option<f32> {
    if token.is_empty() {
        return Some(0.0);
    }
    let case_sensitive = token.iter().any(|b| b.is_ascii_uppercase());
    let mut score = 0.0f32;
    let mut pos = 0usize;
    let mut prev: Option<usize> = None;
    for &qb in token {
        let rel = find_next(&item[pos.min(item.len())..], qb, case_sensitive)?;
        let idx = pos + rel;
        score += 1.0;
        if prev == Some(idx.wrapping_sub(1)) && idx > 0 {
            score += 1.5;
        }
        if idx == 0 {
            score += 2.0;
        } else {
            let before = item[idx - 1];
            let here = item[idx];
            if matches!(
                before,
                b'/' | b'\\' | b'_' | b'-' | b'.' | b' ' | b':' | b'>'
            ) || (before.is_ascii_lowercase() && here.is_ascii_uppercase())
            {
                score += 2.0;
            } else if before.is_ascii_digit() && here.is_ascii_alphabetic() {
                score += 0.5;
            }
        }
        prev = Some(idx);
        pos = idx + 1;
        if pos > item.len() {
            return None;
        }
    }
    score -= item.len() as f32 * 0.005;
    Some(score.max(0.1))
}

#[inline]
fn find_next(haystack: &[u8], byte: u8, case_sensitive: bool) -> Option<usize> {
    if case_sensitive || !byte.is_ascii_alphabetic() {
        memchr::memchr(byte, haystack)
    } else {
        memchr::memchr2(
            byte.to_ascii_lowercase(),
            byte.to_ascii_uppercase(),
            haystack,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn subsequence_and_smart_case() {
        let m = PaletteMatcher::new(&["Format Document", "find file", "toggle terminal"]);
        assert!(!m.match_query("fd", 10).is_empty());
        assert!(!m.match_query("Format", 10).is_empty());
        assert!(
            m.match_query("FORMAT", 10).is_empty(),
            "uppercase token is case-sensitive"
        );
        assert!(m.match_query("zzz", 10).is_empty());
        assert_eq!(m.match_query("fd", 0).len(), 0);
    }

    #[test]
    fn ranking_prefers_word_starts_and_shorter() {
        let m = PaletteMatcher::new(&["xformatdoc", "Format Document"]);
        let hits = m.match_query("fd", 10);
        assert_eq!(
            hits[0].0, 1,
            "word-boundary hit should rank first: {hits:?}"
        );
    }

    #[test]
    fn empty_query_lists_in_order_capped() {
        let m = PaletteMatcher::new(&["a", "b", "c"]);
        assert_eq!(m.match_query("  ", 2), vec![(0, 1.0), (1, 1.0)]);
        assert_eq!(PaletteMatcher::new(&[]).len(), 0);
        assert!(PaletteMatcher::new(&[]).is_empty());
    }

    proptest::proptest! {
        #[test]
        fn scorer_agrees_with_subsequence_reference(
            needle in "[a-z]{1,5}",
            haystack in "[a-z _-]{0,24}",
        ) {
            let m = PaletteMatcher::new(&[Box::leak(haystack.clone().into_boxed_str()) as &str]);
            let expect = {
                let mut pos = 0usize;
                let mut ok = true;
                for b in needle.bytes() {
                    match haystack.as_bytes()[pos..].iter().position(|&c| c == b) {
                        Some(rel) => pos += rel + 1,
                        None => { ok = false; break; }
                    }
                }
                ok
            };
            proptest::prop_assert_eq!(m.match_query(&needle, 1).len() == 1, expect);
        }
    }
}
