//! Regression tests for the W2 hash/diff fixes: Tier-2 window
//! boundary failures (W1-doc-review Finding 1), caller-supplied
//! line-start validation (Finding 3), and CRLF/CR/emoji/empty/EOF
//! fuzz over the reconstruction invariant.

use scode_doc::{
    DiffResult, DiffScratch, Rope, apply_byte_edits_to_rope, apply_byte_edits_to_string,
    apply_edits_to_string, diff_ropes_with_line_starts, diff_strs,
};
use scode_proto::DocumentConfig;

fn assert_reconstructs(old: &str, new: &str, result: &DiffResult) {
    assert_eq!(
        apply_byte_edits_to_string(old, &result.byte_edits).unwrap(),
        new,
        "byte edits do not reconstruct"
    );
    assert_eq!(
        apply_edits_to_string(old, &result.utf16_edits).unwrap(),
        new,
        "utf16 edits do not reconstruct"
    );
    let mut rope = Rope::from_str(old);
    apply_byte_edits_to_rope(&mut rope, &result.byte_edits).unwrap();
    assert_eq!(rope.to_string(), new, "rope application disagrees");
}

fn check(old: &str, new: &str) -> DiffResult {
    let config = DocumentConfig::default();
    let mut scratch = DiffScratch::new();
    let result = diff_strs(old, new, &config, &mut scratch);
    assert_reconstructs(old, new, &result);
    result
}

fn check_with_starts(old: &str, new: &str, starts: &[u32]) -> DiffResult {
    let config = DocumentConfig::default();
    let mut scratch = DiffScratch::new();
    let rope = Rope::from_str(old);
    let result = diff_ropes_with_line_starts(&rope, new, &config, &mut scratch, starts);
    assert_reconstructs(old, new, &result);
    result
}

fn head() -> String {
    "head line\n".repeat(20)
}

// Finding 1, case 1: suffix is a line start in old only.
#[test]
fn tier2_suffix_line_start_old_only() {
    let tail = "tail one\ntail two\ntail three\n";
    let old = format!("{}{}\n{}", head(), "o".repeat(5000), tail);
    let new = format!("{}{}x{}", head(), "n".repeat(5000), tail);
    let result = check(&old, &new);
    assert!(result.used_imara, "expected tier 2: {result:?}");
}

// Finding 1, case 2: suffix is a line start in new only.
#[test]
fn tier2_suffix_line_start_new_only() {
    let tail = "tail one\ntail two\ntail three\n";
    let old = format!("{}{}x{}", head(), "o".repeat(5000), tail);
    let new = format!("{}{}\n{}", head(), "n".repeat(5000), tail);
    let result = check(&old, &new);
    assert!(result.used_imara, "expected tier 2: {result:?}");
}

// Finding 1, case 3: suffix has no line break to EOF (and is a
// line start in old only).
#[test]
fn tier2_suffix_no_line_break_to_eof() {
    let tail = "tail-no-newline-at-eof";
    let old = format!("{}{}\n{}", head(), "o".repeat(5000), tail);
    let new = format!("{}{}x{}", head(), "n".repeat(5000), tail);
    let result = check(&old, &new);
    assert!(result.used_imara, "expected tier 2: {result:?}");
}

// Finding 1, case 4: prefix falls between `\r` and `\n` (old CRLF
// vs new CR-only). The old `\r` must not be dropped.
#[test]
fn tier2_prefix_inside_crlf_old() {
    let prefix_text = "alpha line\nbeta line\r";
    let tail = "tail line\nend\n";
    let old = format!("{prefix_text}\n{}\n{tail}", "o".repeat(5000));
    let new = format!("{prefix_text}X{}x{tail}", "n".repeat(5000));
    let result = check(&old, &new);
    assert!(result.used_imara, "expected tier 2: {result:?}");
}

// Mirror: prefix inside CRLF in new only.
#[test]
fn tier2_prefix_inside_crlf_new() {
    let prefix_text = "alpha line\nbeta line\r";
    let tail = "tail line\nend\n";
    let old = format!("{prefix_text}X{}x{tail}", "o".repeat(5000));
    let new = format!("{prefix_text}\n{}\n{tail}", "n".repeat(5000));
    let result = check(&old, &new);
    assert!(result.used_imara, "expected tier 2: {result:?}");
}

// Suffix begins between `\r` and `\n` in old (mid_end in a CRLF).
#[test]
fn tier2_suffix_inside_crlf() {
    let tail = "\ntail lines here\nmore tail\n";
    let old = format!("{}{}\r{}", head(), "o".repeat(5000), tail);
    let new = format!("{}{}x{}", head(), "n".repeat(5000), tail);
    let result = check(&old, &new);
    assert!(result.used_imara, "expected tier 2: {result:?}");
}

// Controls: symmetric endings (both LF, both CRLF, CR-only).
#[test]
fn tier2_symmetric_endings_controls() {
    let tail = "tail one\ntail two\n";
    for (old_end, new_end) in [("\n", "\n"), ("\r\n", "\r\n"), ("\r", "\r"), ("x", "x")] {
        let old = format!("{}{}{old_end}{tail}", head(), "o".repeat(5000));
        let new = format!("{}{}{new_end}{tail}", head(), "n".repeat(5000));
        let result = check(&old, &new);
        assert!(result.used_imara, "ending {old_end:?}: {result:?}");
    }
    // CR-only document throughout.
    let old = format!("{}\r{}\r{}", "a".repeat(3000), "o".repeat(5000), "tail\r");
    let new = format!("{}\r{}\r{}", "a".repeat(3000), "n".repeat(5000), "tail\r");
    let result = check(&old, &new);
    assert!(result.used_imara, "cr-only: {result:?}");
}

// Emoji / CJK at and around the prefix/suffix boundaries.
#[test]
fn tier2_emoji_cjk_boundaries() {
    let head = "\u{1f600}\u{1f600}\u{1f600} \u{4e2d}\u{6587}\u{6807}\u{9898}\u{884c}\n";
    let mid_old: String = "\u{4e2d}\u{1f600} mixed content line\n".repeat(300);
    let mid_new = mid_old.replace("mixed", "MIXED");
    let tail = "\u{1f600}\u{5c3e}\u{5df4}\u{884c}\nend\n";
    let old = format!("{head}{mid_old}{tail}");
    let new = format!("{head}{mid_new}{tail}");
    let result = check(&old, &new);
    assert!(result.used_imara, "expected tier 2: {result:?}");

    // Changes immediately after an emoji at the prefix edge and
    // far into the run, so the middle span exceeds the fast path.
    let old2 = format!("{head}{}", "x".repeat(6000));
    let new2 = format!("{head}Y{}Z{}", "x".repeat(5000), "x".repeat(998));
    let result = check(&old2, &new2);
    assert!(result.used_imara, "expected tier 2: {result:?}");
}

// Empty documents and edits at EOF.
#[test]
fn empty_and_eof_cases() {
    assert!(check("", "").is_empty());
    check("", "inserted text");
    check("deleted text", "");
    let big: String = "line of content here\n".repeat(400);
    check("", &big);
    check(&big, "");

    // Changes at EOF with no trailing newline; middle still large
    // (first and last bytes of the trailing run both differ).
    let old = format!(
        "{}{}",
        "line of content here\n".repeat(300),
        "o".repeat(5000)
    );
    let new = format!(
        "{}{}{}{}",
        "line of content here\n".repeat(300),
        "n".repeat(2500),
        "o".repeat(2000),
        "n".repeat(500)
    );
    let result = check(&old, &new);
    assert!(result.used_imara, "expected tier 2: {result:?}");

    // Pure insertion at EOF after a large identical prefix.
    let old = "x".repeat(6000);
    let new = format!("{}tail insertion at eof", "x".repeat(6000));
    check(&old, &new);
    check(&new, &old);
}

// Finding 3: bogus caller-supplied line starts must never panic
// and must still reconstruct (invalid tables are ignored).
#[test]
fn bogus_line_starts_never_panic() {
    // Unicode old text: byte 2 is inside the first 3-byte char.
    let old = format!(
        "\u{4e2d}\u{1f600}\u{5f00}\u{5934}\n{}",
        "\u{4e2d}\u{6587} \u{1f600} content line\n".repeat(400)
    );
    let mut new = old.clone();
    new = new.replacen("content", "CHANGED", 1);
    new = new.replacen("content", "modified!", 1);
    for starts in [
        &[0u32, 2][..],
        &[0u32, 3, 10, 999_999][..],
        &[0u32, 10, 3][..],
        &[5u32, 10][..],
        &[0u32, 1, 2, 3, 4, 5][..],
        &[0u32][..],
    ] {
        check_with_starts(&old, &new, starts);
    }

    // ASCII old text with the same bogus tables (tier-2 window).
    let old = format!("{}{}\ntail\n", head(), "o".repeat(5000));
    let new = format!("{}{}\ntail\n", head(), "n".repeat(5000));
    for starts in [&[0u32, 2][..], &[0u32, 3, 10, 999_999][..], &[7u32, 9][..]] {
        check_with_starts(&old, &new, starts);
    }
}

// Tier 3 with an insert+delete length shift must reconstruct.
#[test]
fn tier3_insert_shift_reconstructs() {
    let mut old = String::new();
    for i in 0..8_000 {
        old.push_str(&format!("line {i} some reasonably ordinary content\n"));
    }
    let mut new = old.clone();
    let at = new.find("line 2000").unwrap();
    new.insert_str(at, "an inserted line of text\n");
    let del = new.find("line 5000").unwrap();
    let end = new[del..].find('\n').unwrap() + del + 1;
    new.replace_range(del..end, "");
    let at = new.find("line 7000").unwrap();
    new.replace_range(at..at + 4, "LINE");
    let config = DocumentConfig::default();
    let mut scratch = DiffScratch::new();
    let rope = Rope::from_str(&old);
    let result = scode_doc::diff_ropes(&rope, &new, &config, &mut scratch);
    assert!(result.used_block_mode, "expected tier 3: {result:?}");
    assert_reconstructs(&old, &new, &result);
}

// Deterministic token-soup fuzz over the reconstruction invariant.
struct Lcg(u64);

impl Lcg {
    fn next(&mut self) -> u64 {
        self.0 = self
            .0
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        self.0 >> 33
    }
    fn below(&mut self, n: usize) -> usize {
        (self.next() % (n.max(1) as u64)) as usize
    }
}

#[test]
fn deterministic_fuzz_reconstruction() {
    const TOKENS: &[&str] = &[
        "a",
        "bc",
        " ",
        "\n",
        "\r\n",
        "\r",
        "\u{4e2d}",
        "\u{1f600}",
        "\u{e9}",
        "xyz",
        "\n\n",
        "line ",
    ];
    let mut rng = Lcg(0x853c_49e6_748f_ea9b);
    for iter in 0..120usize {
        let target = [0usize, 5, 200, 6_000][iter % 4];
        let mut old = String::new();
        while old.len() < target {
            old.push_str(TOKENS[rng.below(TOKENS.len())]);
        }
        let mut new = old.clone();
        let edits = 1 + rng.below(3);
        for _ in 0..edits {
            let mut bounds: Vec<usize> = new.char_indices().map(|(i, _)| i).collect();
            bounds.push(new.len());
            if bounds.len() < 2 {
                new.push_str(TOKENS[rng.below(TOKENS.len())]);
                continue;
            }
            let lo = rng.below(bounds.len() - 1);
            let hi = lo + rng.below(bounds.len() - lo);
            let mut replacement = String::new();
            for _ in 0..rng.below(4) {
                replacement.push_str(TOKENS[rng.below(TOKENS.len())]);
            }
            new.replace_range(bounds[lo]..bounds[hi], &replacement);
        }
        let config = DocumentConfig::default();
        let mut scratch = DiffScratch::new();
        let result = diff_strs(&old, &new, &config, &mut scratch);
        assert_eq!(
            apply_byte_edits_to_string(&old, &result.byte_edits).unwrap(),
            new,
            "iter {iter} target {target}"
        );
        assert_eq!(
            apply_edits_to_string(&old, &result.utf16_edits).unwrap(),
            new,
            "iter {iter} target {target} (utf16)"
        );
    }
}
