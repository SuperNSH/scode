//! Regressions for panics the property tests found on fresh seeds (2026-12-23):
//! a raw byte offset inside a multi-byte char after an edit, and an empty
//! search pattern.

mod common;

use common::*;
use scode_vim::VimMode;
use scode_vim::regex::Regex;

#[test]
fn indent_after_a_multibyte_substitute_keeps_the_cursor_in_the_text() {
    let mut h = ed("ab cd\n\nef");
    feed(&mut h, "j");
    feed(&mut h, "s");
    feed(&mut h, "é");
    feed(&mut h, "<esc>");
    feed(&mut h, ">");
    feed(&mut h, "l");
    let (line, col) = cur(&h);
    assert_eq!(line, 1);
    assert!(col <= 2, "cursor {col} inside {:?}", text(&h));
    let all = text(&h);
    let second = all.lines().nth(1).unwrap_or("");
    assert!(second.ends_with('é'), "{second:?}");
}

#[test]
fn an_empty_literal_pattern_matches_everywhere() {
    let re = Regex::with_case("", None, true).unwrap();
    assert!(re.is_match_line("abcd"));
    assert!(re.is_match_line(""));
    let mut h = ed("abcd\n\nef");
    feed(&mut h, "/<cr>");
    feed(&mut h, ":/<cr>");
    assert_eq!(mode(&h), VimMode::Normal);
}
