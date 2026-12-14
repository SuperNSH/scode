//! Edge-case tests for W2 coords: stale ASCII-flag regression
//! (Finding 7), exhaustive public coordinate equivalence against a
//! naive reference, memchr scan/EOL equivalence, and batch
//! sorted/unsorted/error semantics.
//!
//! The `pub(crate)` `*_rope` helpers are verified exhaustively in
//! the unit tests inside `coords.rs` (integration tests can only
//! reach the public API); here the public free functions and
//! `DocCoords` are checked against an independent naive model.

use scode_doc::{
    DocCoords, Rope, byte_to_line_col, byte_to_line_col_byte, byte_to_utf16, byte_to_utf16_in_str,
    count_exotic_breaks_rope, count_exotic_breaks_str, detect_eol_rope, detect_eol_str,
    is_exotic_line_break, line_col_byte_to_byte, line_col_to_byte, line_starts_for_rope,
    line_starts_for_str, rope_is_ascii, scan_rope, scan_str, utf16_len_str, utf16_to_byte,
    utf16_to_byte_in_str,
};
use scode_proto::{EolKind, LineCol, LineColByte};

fn naive_line_starts(s: &str) -> Vec<u32> {
    let mut starts = vec![0u32];
    let mut chars = s.chars().peekable();
    let mut pos = 0usize;
    while let Some(ch) = chars.next() {
        pos += ch.len_utf8();
        if ch == '\r' {
            if chars.peek() == Some(&'\n') {
                pos += 1;
                chars.next();
            }
            starts.push(pos as u32);
        } else if ch == '\n' {
            starts.push(pos as u32);
        }
    }
    starts
}

fn naive_byte_to_line_col(s: &str, byte: u32) -> Option<LineCol> {
    if byte as usize > s.len() || !s.is_char_boundary(byte as usize) {
        return None;
    }
    let starts = naive_line_starts(s);
    let line = starts.partition_point(|&st| st <= byte).saturating_sub(1);
    let start = starts[line] as usize;
    let col = s[start..byte as usize].encode_utf16().count();
    Some(LineCol::new(line as u32, col as u32))
}

fn naive_line_col_to_byte(s: &str, pos: LineCol) -> Option<u32> {
    let starts = naive_line_starts(s);
    let start = *starts.get(pos.line as usize)? as usize;
    let bound = starts
        .get(pos.line as usize + 1)
        .map_or(s.len(), |&v| v as usize);
    let mut units = 0usize;
    for (rel, ch) in s[start..bound].char_indices() {
        if units == pos.column_utf16 as usize {
            return Some((start + rel) as u32);
        }
        if units + ch.len_utf16() > pos.column_utf16 as usize {
            return None;
        }
        units += ch.len_utf16();
    }
    if units == pos.column_utf16 as usize {
        return Some(bound as u32);
    }
    None
}

fn assert_same<T: std::fmt::Debug + PartialEq>(
    a: Result<T, scode_proto::ScodeError>,
    b: Option<T>,
    ctx: &str,
) {
    match (a, b) {
        (Ok(x), Some(y)) => assert_eq!(x, y, "{ctx}"),
        (Err(_), None) => {}
        (a, b) => panic!("mismatch for {ctx}: {a:?} vs naive {b:?}"),
    }
}

const TEXTS: &[&str] = &[
    "",
    "a",
    "hello\nworld\n",
    "a\r\nb\rc\n",
    "a中🦀éx\r\ny\rz\n",
    "\n\n",
    "trailing\r\n",
    "trailing\r",
    "no breaks 中🦀",
    "\r\n\r\n",
    "x\u{b}y\u{c}z\u{85}w\u{2028}v\u{2029}u",
];

#[test]
fn stale_ascii_flag_true_on_unicode_rope_is_exact() {
    let text = "a中🦀\r\nbé";
    let rope = Rope::from_str(text);
    assert!(!rope_is_ascii(&rope));
    for byte in 0..=(text.len() as u32) {
        let expected = byte_to_utf16(&rope, false, byte);
        let stale = byte_to_utf16(&rope, true, byte);
        match (&stale, &expected) {
            (Ok(x), Ok(y)) => assert_eq!(x, y, "byte_to_utf16 stale @{byte}"),
            (Err(_), Err(_)) => {}
            _ => panic!("byte_to_utf16 stale mismatch @{byte}: {stale:?} vs {expected:?}"),
        }
        let exp_lc = byte_to_line_col(&rope, false, byte);
        let stale_lc = byte_to_line_col(&rope, true, byte);
        match (&stale_lc, &exp_lc) {
            (Ok(x), Ok(y)) => assert_eq!(x, y, "byte_to_line_col stale @{byte}"),
            (Err(_), Err(_)) => {}
            _ => panic!("byte_to_line_col stale mismatch @{byte}"),
        }
    }
    // Mid-char bytes and surrogate splits must error despite stale true.
    assert!(byte_to_utf16(&rope, true, 2).is_err()); // inside 中 (1..4)
    assert!(byte_to_line_col(&rope, true, 2).is_err());
    assert!(utf16_to_byte(&rope, true, 3).is_err()); // inside 🦀 pair (2..4)
    let total = text.encode_utf16().count() as u32;
    for unit in 0..=total {
        let expected = utf16_to_byte(&rope, false, unit);
        let stale = utf16_to_byte(&rope, true, unit);
        match (&stale, &expected) {
            (Ok(x), Ok(y)) => assert_eq!(x, y, "utf16_to_byte stale @{unit}"),
            (Err(_), Err(_)) => {}
            _ => panic!("utf16_to_byte stale mismatch @{unit}"),
        }
    }
    // Stale false on an ASCII rope is likewise exact.
    let ascii_rope = Rope::from_str("ab\ncd");
    assert_eq!(byte_to_utf16(&ascii_rope, false, 4).unwrap(), 4);
    assert_eq!(utf16_to_byte(&ascii_rope, false, 4).unwrap(), 4);
    assert_eq!(
        line_col_to_byte(&ascii_rope, false, LineCol::new(1, 2)).unwrap(),
        5
    );
    assert_eq!(
        byte_to_line_col(&ascii_rope, false, 5).unwrap(),
        LineCol::new(1, 2)
    );
}

#[test]
fn public_coords_match_naive_exhaustively() {
    for &text in TEXTS {
        let rope = Rope::from_str(text);
        let coords = DocCoords::new(text);
        let starts = naive_line_starts(text);
        assert_eq!(coords.line_starts(), starts.as_slice(), "{text:?}");
        for byte in 0..=(text.len() as u32 + 1) {
            let naive = naive_byte_to_line_col(text, byte);
            assert_same(
                byte_to_line_col(&rope, true, byte),
                naive,
                &format!("{text:?} free byte_to_line_col @{byte}"),
            );
            assert_same(
                coords.byte_to_line_col(byte),
                naive,
                &format!("{text:?} coords byte_to_line_col @{byte}"),
            );
            let naive_byte = if byte as usize <= text.len() && text.is_char_boundary(byte as usize)
            {
                let lc = naive.unwrap();
                let line_start = starts[lc.line as usize] as usize;
                Some(LineColByte::new(lc.line, byte - line_start as u32))
            } else {
                None
            };
            assert_same(
                byte_to_line_col_byte(&rope, byte),
                naive_byte,
                &format!("{text:?} free byte_to_line_col_byte @{byte}"),
            );
            assert_same(
                coords.byte_to_line_col_byte(byte),
                naive_byte,
                &format!("{text:?} coords byte_to_line_col_byte @{byte}"),
            );
            let naive_u16 = if byte as usize <= text.len() && text.is_char_boundary(byte as usize) {
                Some(text[..byte as usize].encode_utf16().count() as u32)
            } else {
                None
            };
            assert_same(
                byte_to_utf16(&rope, true, byte),
                naive_u16,
                &format!("{text:?} byte_to_utf16 @{byte}"),
            );
        }
        let nlines = starts.len() as u32;
        for line in 0..=(nlines + 1) {
            for col in 0..=26u32 {
                let pos = LineCol::new(line, col);
                let naive = naive_line_col_to_byte(text, pos);
                assert_same(
                    line_col_to_byte(&rope, true, pos),
                    naive,
                    &format!("{text:?} free line_col_to_byte {pos:?}"),
                );
                assert_same(
                    coords.line_col_to_byte(pos),
                    naive,
                    &format!("{text:?} coords line_col_to_byte {pos:?}"),
                );
                let posb = LineColByte::new(line, col);
                // byte-column form: valid iff byte lands on a boundary
                // within the line; compare directly with the library.
                let via_lib = coords.line_col_byte_to_byte(posb);
                if let Ok(byte) = via_lib {
                    assert!(text.is_char_boundary(byte as usize), "{text:?} {posb:?}");
                    let back = coords.byte_to_line_col_byte(byte).unwrap();
                    assert!(
                        back == posb || (back.line == posb.line + 1 && back.column_byte == 0),
                        "{text:?} roundtrip {posb:?} via {byte} gave {back:?}"
                    );
                }
                assert_same(
                    line_col_byte_to_byte(&rope, posb),
                    coords.line_col_byte_to_byte(posb).ok(),
                    &format!("{text:?} line_col_byte free vs coords {posb:?}"),
                );
            }
        }
        assert!(byte_to_utf16(&rope, true, u32::MAX).is_err());
        assert!(utf16_to_byte(&rope, true, u32::MAX).is_err());
        assert!(byte_to_line_col(&rope, true, u32::MAX).is_err());
    }
}

fn naive_eol(s: &str) -> EolKind {
    let (mut lf, mut crlf, mut cr) = (false, false, false);
    let mut chars = s.chars().peekable();
    while let Some(ch) = chars.next() {
        match ch {
            '\r' => {
                if chars.peek() == Some(&'\n') {
                    chars.next();
                    crlf = true;
                } else {
                    cr = true;
                }
            }
            '\n' => lf = true,
            _ => {}
        }
    }
    match (lf, crlf, cr) {
        (true, false, false) => EolKind::Lf,
        (false, true, false) => EolKind::CrLf,
        (false, false, true) => EolKind::Cr,
        (false, false, false) => EolKind::Lf,
        _ => EolKind::Mixed,
    }
}

#[test]
fn scan_and_eol_match_naive() {
    for &text in TEXTS {
        let rope = Rope::from_str(text);
        let scan = scan_str(text);
        assert_eq!(scan.line_starts, naive_line_starts(text), "{text:?}");
        let naive_exotic = text.chars().filter(|&c| is_exotic_line_break(c)).count();
        assert_eq!(scan.exotic_breaks, naive_exotic, "{text:?}");
        assert_eq!(scan_rope(&rope), scan, "{text:?}");
        assert_eq!(line_starts_for_str(text), naive_line_starts(text));
        assert_eq!(line_starts_for_rope(&rope), naive_line_starts(text));
        assert_eq!(count_exotic_breaks_str(text), naive_exotic);
        assert_eq!(count_exotic_breaks_rope(&rope), naive_exotic);
        assert_eq!(detect_eol_str(text), naive_eol(text), "{text:?}");
        assert_eq!(detect_eol_rope(&rope), naive_eol(text), "{text:?}");
    }
}

#[test]
fn batch_matches_singles_sorted_unsorted_and_on_error() {
    for &text in &[
        "ab\ncd\r\nef中🦀gh\n",
        "only ascii\nlines\nhere\n",
        "中🦀\r\nx\ry\n",
    ] {
        let coords = DocCoords::new(text);
        let boundaries: Vec<u32> = text
            .char_indices()
            .map(|(b, _)| b as u32)
            .chain(std::iter::once(text.len() as u32))
            .collect();
        let singles: Vec<LineCol> = boundaries
            .iter()
            .map(|&b| coords.byte_to_line_col(b).unwrap())
            .collect();
        let mut out: Vec<LineCol> = Vec::new();
        coords
            .batch_byte_to_line_col(&boundaries, &mut out)
            .unwrap();
        assert_eq!(out, singles, "{text:?} sorted batch");
        let mut rev = boundaries.clone();
        rev.reverse();
        let rev_singles: Vec<LineCol> = rev
            .iter()
            .map(|&b| coords.byte_to_line_col(b).unwrap())
            .collect();
        coords.batch_byte_to_line_col(&rev, &mut out).unwrap();
        assert_eq!(out, rev_singles, "{text:?} reversed batch");
        // line_col -> byte batch (positions from boundaries, sorted by byte)
        let expected_bytes: Vec<u32> = singles
            .iter()
            .map(|&p| coords.line_col_to_byte(p).unwrap())
            .collect();
        let mut outb: Vec<u32> = Vec::new();
        coords.batch_line_col_to_byte(&singles, &mut outb).unwrap();
        assert_eq!(outb, expected_bytes, "{text:?} batch reverse");
        // byte <-> utf16 batches sorted
        let utf16s: Vec<u32> = boundaries
            .iter()
            .map(|&b| coords.byte_to_utf16(b).unwrap())
            .collect();
        let mut outu: Vec<u32> = Vec::new();
        coords.batch_byte_to_utf16(&boundaries, &mut outu).unwrap();
        assert_eq!(outu, utf16s, "{text:?} batch b2u");
        coords.batch_utf16_to_byte(&utf16s, &mut outb).unwrap();
        assert_eq!(outb, boundaries, "{text:?} batch u2b");
        // OOB at end: error, out keeps prior successes.
        let mut bad = boundaries.clone();
        bad.push(text.len() as u32 + 9);
        assert!(coords.batch_byte_to_line_col(&bad, &mut out).is_err());
        assert_eq!(out, singles, "{text:?} batch OOB out");
        let bad_pos = {
            let mut v = singles.clone();
            v.push(LineCol::new(999, 0));
            v
        };
        assert!(coords.batch_line_col_to_byte(&bad_pos, &mut outb).is_err());
        assert_eq!(outb.len(), singles.len(), "{text:?} batch_line_col OOB out");
    }
}

#[test]
fn utf16_len_str_swar_matches_std_on_long_mixed_text() {
    let mut text = String::new();
    for i in 0..400 {
        text.push_str(&format!("line {i:04} 中🦀é abcdefghijklmnopqrstuvwxyz\n"));
    }
    assert_eq!(utf16_len_str(&text), text.encode_utf16().count());
    for (byte, _) in text.char_indices().step_by(997) {
        assert_eq!(
            byte_to_utf16_in_str(&text, byte).unwrap(),
            text[..byte].encode_utf16().count()
        );
        let units = text[..byte].encode_utf16().count();
        assert_eq!(utf16_to_byte_in_str(&text, units).unwrap(), byte);
    }
    let ascii = "a".repeat(10_000);
    assert_eq!(utf16_len_str(&ascii), 10_000);
    assert_eq!(byte_to_utf16_in_str(&ascii, 9_999).unwrap(), 9_999);
}

#[test]
fn empty_document_conversions() {
    let coords = DocCoords::new("");
    assert_eq!(coords.byte_to_line_col(0).unwrap(), LineCol::new(0, 0));
    assert_eq!(coords.line_col_to_byte(LineCol::new(0, 0)).unwrap(), 0);
    assert_eq!(coords.byte_to_utf16(0).unwrap(), 0);
    assert_eq!(coords.utf16_to_byte(0).unwrap(), 0);
    assert!(coords.byte_to_line_col(1).is_err());
    assert!(coords.line_col_to_byte(LineCol::new(0, 1)).is_err());
    assert!(coords.line_col_to_byte(LineCol::new(1, 0)).is_err());
}
#[test]
fn public_utf16_conversions_after_same_length_rope_edit() {
    // Same byte length, different UTF-16 distribution: replacing
    // "abcd" (4 bytes, 4 units) with one crab (4 bytes, 2 units)
    // must not serve stale offsets through the cached index path.
    let mut rope = Rope::from_str("abcd\u{4e2d}xyz");
    assert_eq!(byte_to_utf16(&rope, false, 4).unwrap(), 4);
    assert_eq!(utf16_to_byte(&rope, false, 4).unwrap(), 4);
    rope.remove(0..4);
    rope.insert(0, "\u{1f980}");
    assert_eq!(byte_to_utf16(&rope, false, 4).unwrap(), 2);
    assert_eq!(utf16_to_byte(&rope, false, 2).unwrap(), 4);
    assert!(utf16_to_byte(&rope, false, 1).is_err()); // inside crab pair
    assert!(byte_to_utf16(&rope, false, 5).is_err()); // inside CJK char (bytes 4..7)
    // ASCII rope edited into a Unicode rope at the same length.
    let mut ascii = Rope::from_str("abcd");
    assert_eq!(byte_to_utf16(&ascii, false, 4).unwrap(), 4);
    ascii.remove(0..1);
    ascii.insert(0, "\u{4e2d}");
    assert_eq!(byte_to_utf16(&ascii, false, 3).unwrap(), 1);
    assert_eq!(utf16_to_byte(&ascii, false, 1).unwrap(), 3);
}

#[test]
fn large_unicode_doc_exhaustive_utf16_roundtrip() {
    // ~10 KiB of mixed-width text: spans many ropey chunks and
    // index blocks, with CRLF and combining marks throughout.
    let text = "a\u{4e2d}\u{1f980}e\u{301}\r\n".repeat(800);
    let rope = Rope::from_str(&text);
    let coords = DocCoords::new(&text);
    for byte in 0..=(text.len() as u32) {
        let boundary = text.is_char_boundary(byte as usize);
        let via_coords = coords.byte_to_utf16(byte);
        let via_free = byte_to_utf16(&rope, true, byte);
        match (via_coords, via_free) {
            (Ok(u), Ok(v)) => {
                assert!(boundary, "byte {byte} unexpectedly ok");
                assert_eq!(u, v, "byte {byte}");
                assert_eq!(u as usize, text[..byte as usize].encode_utf16().count());
                assert_eq!(coords.utf16_to_byte(u).unwrap(), byte);
                assert_eq!(utf16_to_byte(&rope, true, u).unwrap(), byte);
            }
            (Err(_), Err(_)) => assert!(!boundary, "byte {byte} unexpectedly err"),
            other => panic!("byte {byte} mismatch: {other:?}"),
        }
    }
    let total = text.encode_utf16().count() as u32;
    for unit in 0..=total {
        let via_coords = coords.utf16_to_byte(unit);
        match via_coords {
            Ok(byte) => {
                assert_eq!(coords.byte_to_utf16(byte).unwrap(), unit, "unit {unit}");
            }
            Err(_) => {
                // Only surrogate splits may fail inside range.
                assert!(unit < total, "unit {unit} at end unexpectedly err");
            }
        }
    }
    assert!(coords.byte_to_utf16(text.len() as u32 + 1).is_err());
    assert!(coords.utf16_to_byte(total + 1).is_err());
}
