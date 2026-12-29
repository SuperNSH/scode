//! Property tests and public-API integration tests for `scode-proto`.
//!
//! The property tests pin the invariants downstream crates rely on:
//! revisions only move forward, ranges validate without panicking on
//! any `u32` input, UTF-16 lengths match `str::encode_utf16`, and
//! coalescing/merging touches only the fields it should.

use proptest::prelude::*;
use scode_proto::*;

#[test]
fn error_codes_match_prd_030_section_7_exactly() {
    let expected = [
        (ErrorCode::Io, "E_IO"),
        (ErrorCode::NotFound, "E_NOT_FOUND"),
        (ErrorCode::Conflict, "E_CONFLICT"),
        (ErrorCode::Encoding, "E_ENCODING"),
        (ErrorCode::Lsp, "E_LSP"),
        (ErrorCode::LspTimeout, "E_LSP_TIMEOUT"),
        (ErrorCode::Parse, "E_PARSE"),
        (ErrorCode::Cancelled, "E_CANCELLED"),
        (ErrorCode::Permission, "E_PERMISSION"),
        (ErrorCode::Unsupported, "E_UNSUPPORTED"),
        (ErrorCode::Internal, "E_INTERNAL"),
        (ErrorCode::Timeout, "E_TIMEOUT"),
    ];
    assert_eq!(ErrorCode::ALL, expected.map(|(code, _)| code));
    for (code, text) in expected {
        assert_eq!(code.as_str(), text);
        assert_eq!(code.to_string(), text);
        assert_eq!(text.parse::<ErrorCode>().unwrap(), code);
        assert_eq!(
            serde_json::from_str::<ErrorCode>(&serde_json::to_string(&code).unwrap()).unwrap(),
            code
        );
    }
    // All codes distinct.
    let mut seen = std::collections::HashSet::new();
    for code in ErrorCode::ALL {
        assert!(seen.insert(code.as_str()));
    }
}

#[test]
fn public_api_emoji_edit_round_trips() {
    let edit = TextEdit::replace(0, 2, "\u{1f980}\u{4e2d}").unwrap();
    assert_eq!(edit.new_len_utf16(), 3); // surrogate pair (2) + CJK (1)
    let json = serde_json::to_string(&edit).unwrap();
    assert_eq!(serde_json::from_str::<TextEdit>(&json).unwrap(), edit);
}

proptest! {
    #[test]
    fn revision_next_is_strictly_newer_below_max(rev in 0..u64::MAX) {
        let revision = Revision(rev);
        prop_assert!(revision.next().is_newer_than(revision));
        prop_assert_eq!(revision.next().as_u64(), rev + 1);
        prop_assert_eq!(Revision::ZERO.next(), Revision(1));
    }

    #[test]
    fn request_id_next_increments_below_max(id in 0..u64::MAX) {
        prop_assert_eq!(RequestId(id).next().as_u64(), id + 1);
    }

    #[test]
    fn byte_range_new_never_panics(a in any::<u32>(), b in any::<u32>()) {
        match ByteRange::new(a, b) {
            Ok(range) => {
                prop_assert!(a <= b);
                prop_assert_eq!(range.start, a);
                prop_assert_eq!(range.end, b);
                prop_assert_eq!(range.len(), b - a);
            }
            Err(err) => {
                prop_assert!(a > b);
                prop_assert_eq!(err.code, ErrorCode::Parse);
            }
        }
    }

    #[test]
    fn byte_range_validate_never_panics(a in any::<u32>(), b in any::<u32>(), doc_len in any::<u32>()) {
        let range = ByteRange { start: a, end: b };
        let result = range.validate(doc_len);
        if a <= b && b <= doc_len {
            prop_assert_eq!(result.unwrap(), range);
        } else {
            prop_assert_eq!(result.unwrap_err().code, ErrorCode::Parse);
        }
        // Queries on arbitrary (possibly inverted) ranges never panic.
        let _ = range.len();
        let _ = range.is_empty();
        let _ = range.contains(a);
        let _ = range.overlaps(ByteRange::from_unordered(a, b));
    }

    #[test]
    fn byte_range_contains_is_half_open(a in any::<u32>(), b in any::<u32>(), offset in any::<u32>()) {
        let range = ByteRange::from_unordered(a, b);
        let expected = (u64::from(range.start)..u64::from(range.end)).contains(&u64::from(offset));
        prop_assert_eq!(range.contains(offset), expected);
    }

    #[test]
    fn utf16_range_validate_never_panics(a in any::<u32>(), b in any::<u32>(), doc_len in any::<u32>()) {
        let range = Utf16Range { start: a, end: b };
        match range.validate(doc_len) {
            Ok(validated) => {
                prop_assert!(a <= b && b <= doc_len);
                prop_assert_eq!(validated, range);
            }
            Err(err) => {
                prop_assert!(a > b || b > doc_len);
                prop_assert_eq!(err.code, ErrorCode::Parse);
            }
        }
        prop_assert_eq!(range.is_empty(), a >= b);
    }

    #[test]
    fn linecol_range_validate_never_panics(l1 in any::<u32>(), c1 in any::<u32>(), l2 in any::<u32>(), c2 in any::<u32>()) {
        let range = LineColRange { start: LineCol::new(l1, c1), end: LineCol::new(l2, c2) };
        let ordered = (l1, c1) <= (l2, c2);
        prop_assert_eq!(range.validate().is_ok(), ordered);
        prop_assert_eq!(range.is_empty(), (l1, c1) == (l2, c2));
        // contains on the start boundary: true iff non-empty and ordered.
        prop_assert_eq!(range.contains(range.start), ordered && !range.is_empty());
    }

    #[test]
    fn text_edit_new_len_utf16_matches_std_encoding(chars in proptest::collection::vec(any::<char>(), 0..24)) {
        let text: String = chars.into_iter().collect();
        let edit = TextEdit::insert(7, text.clone());
        let expected = u32::try_from(text.encode_utf16().count()).unwrap();
        prop_assert_eq!(edit.new_len_utf16(), expected);
    }

    #[test]
    fn text_edit_validate_never_panics(start in any::<u32>(), end in any::<u32>(), doc_len in any::<u32>()) {
        let edit = TextEdit { start_utf16: start, end_utf16: end, new_text: "x".into() };
        match edit.validate(doc_len) {
            Ok(()) => prop_assert!(start <= end && end <= doc_len),
            Err(err) => {
                prop_assert!(start > end || end > doc_len);
                prop_assert_eq!(err.code, ErrorCode::Parse);
            }
        }
        // Length arithmetic is saturating, never panicking.
        let _ = edit.old_len_utf16();
        let _ = edit.is_noop();
    }

    #[test]
    fn byte_edit_validate_never_panics(start in any::<u32>(), end in any::<u32>(), doc_len in any::<u32>()) {
        let edit = ByteEdit { start_byte: start, end_byte: end, new_text: "x".into() };
        let ok = edit.validate(doc_len).is_ok();
        prop_assert_eq!(ok, start <= end && end <= doc_len);
    }

    #[test]
    fn coalesce_adjacent_inserts_concatenates(pieces in proptest::collection::vec(proptest::collection::vec((0u8..26).prop_map(|n| (b'a' + n) as char), 0..4), 0..8)) {
        let pieces: Vec<String> = pieces.into_iter().map(|chars| chars.into_iter().collect()).collect();
        let mut edits: EditList = pieces.iter().map(|piece| TextEdit::insert(7, piece.clone())).collect();
        coalesce_edits(&mut edits);
        if pieces.is_empty() {
            prop_assert!(edits.is_empty());
        } else {
            prop_assert_eq!(edits.len(), 1);
            prop_assert_eq!(edits[0].start_utf16, 7);
            prop_assert_eq!(edits[0].end_utf16, 7);
            let expected = pieces.concat();
            prop_assert_eq!(&*edits[0].new_text, expected.as_str());
        }
    }

    #[test]
    fn delta_validate_monotonic_matches_model(from in 0..(u64::MAX - 10_000), advance in 0u64..1000) {
        let edits: EditList = [TextEdit::insert(0, "x")].into_iter().collect();
        let delta = DocDelta::new(DocId(1), Revision(from), Revision(from + advance), ChangeOrigin::UserTyping, edits, 1);
        prop_assert_eq!(delta.validate_monotonic().is_ok(), advance > 0);
    }

    #[test]
    fn config_merge_only_touches_patched_fields(tab_size in 1u8..=255, diff_cap in 1usize..1_000_000) {
        let mut config = WorkspaceConfig::default();
        let patch = WorkspaceConfigPatch {
            document: Some(DocumentConfigPatch { diff_byte_cap: Some(diff_cap), ..DocumentConfigPatch::default() }),
            editor: Some(EditorConfigPatch { tab_size: Some(tab_size), ..EditorConfigPatch::default() }),
            ..WorkspaceConfigPatch::default()
        };
        config.merge_override(&patch);
        prop_assert_eq!(config.editor.tab_size, tab_size);
        prop_assert_eq!(config.document.diff_byte_cap, diff_cap);
        prop_assert_eq!(config.document.large_file_bytes, DocumentConfig::DEFAULT_LARGE_FILE_BYTES);
        prop_assert!(config.editor.insert_spaces);
        prop_assert_eq!(config.schema_version, 1);
        prop_assert!(config.validate().is_ok());
    }

    #[test]
    fn ranges_and_ids_round_trip_through_json(a in any::<u32>(), b in any::<u32>(), doc in any::<u32>(), rev in any::<u64>()) {
        let range = ByteRange::from_unordered(a, b);
        let range_back: ByteRange = serde_json::from_str(&serde_json::to_string(&range).unwrap()).unwrap();
        prop_assert_eq!(range_back, range);
        let id_back: DocId = serde_json::from_str(&serde_json::to_string(&DocId(doc)).unwrap()).unwrap();
        prop_assert_eq!(id_back, DocId(doc));
        let rev_back: Revision = serde_json::from_str(&serde_json::to_string(&Revision(rev)).unwrap()).unwrap();
        prop_assert_eq!(rev_back, Revision(rev));
        let lc = LineColRange::from_unordered(LineCol::new(a, b), LineCol::new(doc, a));
        let lc_back: LineColRange = serde_json::from_str(&serde_json::to_string(&lc).unwrap()).unwrap();
        prop_assert_eq!(lc_back, lc);
    }
}
