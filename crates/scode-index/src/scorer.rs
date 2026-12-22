//! Subsequence scorer for [`crate::IgnoreIndex`] (original, MIT-consistent
//! in-crate code; no copied matcher). Uses `memchr` to jump between
//! successive query bytes instead of scanning every path byte in Rust.

/// Score `path` (relative, OS-encoded bytes) against a whitespace-tokenised
/// `query`. Returns `None` when any token is not a subsequence of the path.
/// Smart-case: a token containing an uppercase ASCII letter matches
/// case-sensitively; otherwise matching is ASCII case-insensitive.
/// Bonuses: word-boundary / camelCase starts, path-separator starts,
/// consecutive runs, filename hits and extension hits. A small length
/// penalty keeps very long paths below short ones at equal match quality.
pub(crate) fn score_query(path: &[u8], query: &str) -> Option<f32> {
    let mut total = 0.0f32;
    let mut any = false;
    for token in query.split_ascii_whitespace() {
        any = true;
        total += score_token(path, token.as_bytes())?;
    }
    if !any {
        return Some(1.0);
    }
    Some(total.max(0.1))
}

fn score_token(path: &[u8], token: &[u8]) -> Option<f32> {
    if token.is_empty() {
        return Some(0.0);
    }
    let case_sensitive = token.iter().any(|b| b.is_ascii_uppercase());
    let filename_start = path
        .iter()
        .rposition(|&b| b == b'/' || b == b'\\')
        .map(|i| i + 1)
        .unwrap_or(0);
    let extension_start = if filename_start < path.len() {
        path[filename_start..]
            .iter()
            .rposition(|&b| b == b'.')
            .filter(|&i| i > 0)
            .map(|i| filename_start + i)
    } else {
        None
    };
    let mut score = 0.0f32;
    let mut pos = 0usize;
    let mut prev: Option<usize> = None;
    for &qb in token {
        let rel = find_next(&path[pos..], qb, case_sensitive)?;
        let idx = pos + rel;
        score += 1.0;
        if prev == Some(idx.wrapping_sub(1)) && idx > 0 {
            score += 1.5;
        }
        if idx > 0 {
            let before = path[idx - 1];
            let here = path[idx];
            if matches!(before, b'/' | b'\\' | b'_' | b'-' | b'.' | b' ')
                || (before.is_ascii_lowercase() && here.is_ascii_uppercase())
            {
                score += 2.0;
            } else if before.is_ascii_digit() && here.is_ascii_alphabetic() {
                score += 0.5;
            }
        } else {
            score += 2.0;
        }
        if idx >= filename_start {
            score += 0.5;
        }
        if let Some(ext) = extension_start {
            if idx == ext + 1 {
                score += 2.0;
            } else if idx > ext {
                score += 0.5;
            }
        }
        prev = Some(idx);
        pos = idx + 1;
        if pos > path.len() {
            return None;
        }
    }
    score -= path.len() as f32 * 0.005;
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

    fn is_subsequence(needle: &[u8], haystack: &[u8]) -> bool {
        let mut pos = 0;
        for &b in needle {
            let mut found = false;
            while pos < haystack.len() {
                let h = haystack[pos];
                pos += 1;
                if h.eq_ignore_ascii_case(&b) {
                    found = true;
                    break;
                }
            }
            if !found {
                return false;
            }
        }
        true
    }

    #[test]
    fn exact_and_subsequence_match() {
        assert!(score_query(b"src/main.rs", "main").is_some_and(|s| s > 0.0));
        assert!(score_query(b"src/main.rs", "mnrs").is_some_and(|s| s > 0.0));
        assert_eq!(score_query(b"src/main.rs", "xyz"), None);
    }

    #[test]
    fn filename_beats_deep_path_extension_bonus_and_smart_case() {
        let shallow = score_query(b"main.rs", "main").unwrap();
        let deep = score_query(b"a/very/deep/main.rs", "main").unwrap();
        assert!(shallow > deep, "{shallow} > {deep}");
        let with_ext = score_query(b"src/lib.rs", "rs").unwrap();
        assert!(with_ext > 0.0);
        assert_eq!(score_query(b"src/lib", "rs"), None);
        assert!(score_query(b"src/Main.rs", "Main").is_some());
        assert_eq!(score_query(b"src/main.rs", "Main"), None);
        assert_eq!(score_query(b"src/main.rs", "MAIN"), None);
        assert!(score_query(b"src/main.rs", "main rs").is_some());
        assert_eq!(score_query(b"src/main.rs", "main zz"), None);
    }

    #[test]
    fn empty_query_scores_one() {
        assert_eq!(score_query(b"anything", "  "), Some(1.0));
    }

    proptest::proptest! {
        #[test]
        fn scorer_agrees_with_reference_subsequence(needle in "[a-z]{1,5}", haystack in "[a-z/._-]{0,24}") {
            let got = score_query(haystack.as_bytes(), &needle);
            let expect = is_subsequence(needle.as_bytes(), haystack.as_bytes());
            proptest::prop_assert_eq!(got.is_some_and(|s| s > 0.0), expect);
        }
    }
}
