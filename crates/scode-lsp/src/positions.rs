#![forbid(unsafe_code)]

//! Position conversion at the LSP boundary (060 section 3: single
//! source, property-tested). Thin wrappers over
//! scode_doc::coords and scode_proto::LineCol; this module owns no
//! second position mapper. Conversion happens at the boundary only,
//! per negotiated server encoding: utf-16 columns pass through,
//! utf-8 columns go through byte offsets via DocCoords.

use lsp_types::{Position, PositionEncodingKind, Range};
use scode_doc::DocCoords;
use scode_proto::{LineCol, LineColByte, LineColRange, ScodeResult};

/// Negotiated per-server position encoding.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq, Hash)]
pub enum PositionEncoding {
    /// UTF-8 byte columns (preferred when the server offers it).
    Utf8,
    /// UTF-16 code-unit columns (the mandatory LSP default).
    #[default]
    Utf16,
}

impl PositionEncoding {
    /// Wire name of this encoding.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Utf8 => "utf-8",
            Self::Utf16 => "utf-16",
        }
    }

    /// Maps a negotiated lsp-types encoding kind; anything other
    /// than utf-8 (including utf-32 and unknown kinds) falls back
    /// to utf-16 handling by the caller via this type.
    #[must_use]
    pub fn from_kind(kind: &PositionEncodingKind) -> Self {
        if kind.as_str() == "utf-8" {
            Self::Utf8
        } else {
            Self::Utf16
        }
    }

    /// The lsp-types kind offered to servers in preference order.
    #[must_use]
    pub fn kind(self) -> PositionEncodingKind {
        match self {
            Self::Utf8 => PositionEncodingKind::UTF8,
            Self::Utf16 => PositionEncodingKind::UTF16,
        }
    }
}

/// Converts a LineCol (line, utf-16 column) to an LSP position in
/// the given encoding, using coords for the utf-8 path.
pub fn line_col_to_lsp(
    pos: LineCol,
    coords: &DocCoords,
    enc: PositionEncoding,
) -> ScodeResult<Position> {
    match enc {
        PositionEncoding::Utf16 => {
            // M1: even the passthrough encoding is bounds-checked
            // against the mirrored document; u32::MAX / line-999999
            // server or editor positions are errors, never Ok.
            coords.line_col_to_utf16(pos)?;
            Ok(Position {
                line: pos.line,
                character: pos.column_utf16,
            })
        }
        PositionEncoding::Utf8 => {
            let byte = coords.line_col_to_byte(pos)?;
            let lcb: LineColByte = coords.byte_to_line_col_byte(byte)?;
            Ok(Position {
                line: lcb.line,
                character: lcb.column_byte,
            })
        }
    }
}

/// Converts an LSP position in the given encoding back to a
/// LineCol (utf-16 column). Out-of-bounds server positions are
/// errors, never panics.
pub fn lsp_to_line_col(
    pos: &Position,
    coords: &DocCoords,
    enc: PositionEncoding,
) -> ScodeResult<LineCol> {
    match enc {
        PositionEncoding::Utf16 => {
            coords.line_col_to_utf16(LineCol {
                line: pos.line,
                column_utf16: pos.character,
            })?;
            Ok(LineCol {
                line: pos.line,
                column_utf16: pos.character,
            })
        }
        PositionEncoding::Utf8 => {
            let lcb = LineColByte {
                line: pos.line,
                column_byte: pos.character,
            };
            let byte = coords.line_col_byte_to_byte(lcb)?;
            coords.byte_to_line_col(byte)
        }
    }
}

/// Converts a LineColRange to an LSP range in the given encoding.
pub fn line_col_range_to_lsp(
    range: LineColRange,
    coords: &DocCoords,
    enc: PositionEncoding,
) -> ScodeResult<Range> {
    Ok(Range {
        start: line_col_to_lsp(range.start, coords, enc)?,
        end: line_col_to_lsp(range.end, coords, enc)?,
    })
}

/// Converts an LSP range back to a LineColRange, rejecting
/// inverted ranges produced by a misbehaving server.
pub fn lsp_range_to_line_col_range(
    range: &Range,
    coords: &DocCoords,
    enc: PositionEncoding,
) -> ScodeResult<LineColRange> {
    let start = lsp_to_line_col(&range.start, coords, enc)?;
    let end = lsp_to_line_col(&range.end, coords, enc)?;
    LineColRange::new(start, end)
}

/// Converts a range whose columns are expressed in `enc` (raw
/// server units, as carried by an unmirrored edit) into editor
/// (utf-16) coordinates against `coords`. The utf-16 reading is
/// bounds-checked only.
pub fn encoded_range_to_line_col_range(
    range: LineColRange,
    coords: &DocCoords,
    enc: PositionEncoding,
) -> ScodeResult<LineColRange> {
    let convert = |pos: LineCol| match enc {
        PositionEncoding::Utf16 => {
            coords.line_col_to_utf16(pos)?;
            Ok(pos)
        }
        PositionEncoding::Utf8 => {
            let byte = coords.line_col_byte_to_byte(LineColByte {
                line: pos.line,
                column_byte: pos.column_utf16,
            })?;
            coords.byte_to_line_col(byte)
        }
    };
    LineColRange::new(convert(range.start)?, convert(range.end)?)
}

/// Converts a utf-16 offset to an LSP position in the encoding.
pub fn utf16_offset_to_lsp(
    offset_utf16: u32,
    coords: &DocCoords,
    enc: PositionEncoding,
) -> ScodeResult<Position> {
    utf16_offset_to_lsp_fast(offset_utf16, coords, enc)
}

/// Offset-to-position conversion for callers that already hold
/// coords for the same text: the utf-16 conversion itself bounds-
/// checks the offset (range and char boundary), so the result
/// needs no second validation pass. The public `line_col_to_lsp`
/// keeps its own M1 bounds check for entry points that start
/// from an unchecked `LineCol`.
pub(crate) fn utf16_offset_to_lsp_fast(
    offset_utf16: u32,
    coords: &DocCoords,
    enc: PositionEncoding,
) -> ScodeResult<Position> {
    match enc {
        PositionEncoding::Utf16 => {
            let pos = coords.utf16_to_line_col(offset_utf16)?;
            Ok(Position {
                line: pos.line,
                character: pos.column_utf16,
            })
        }
        PositionEncoding::Utf8 => {
            let byte = coords.utf16_to_byte(offset_utf16)?;
            let lcb: LineColByte = coords.byte_to_line_col_byte(byte)?;
            Ok(Position {
                line: lcb.line,
                character: lcb.column_byte,
            })
        }
    }
}

/// Converts an LSP position back to a utf-16 offset.
pub fn lsp_to_utf16_offset(
    pos: &Position,
    coords: &DocCoords,
    enc: PositionEncoding,
) -> ScodeResult<u32> {
    let pos = lsp_to_line_col(pos, coords, enc)?;
    coords.line_col_to_utf16(pos)
}

/// Convenience form building coords from a full text. Scans the
/// text (O(n)); callers with a cached DocCoords should use the
/// coords-taking forms.
pub fn line_col_to_lsp_in_text(
    pos: LineCol,
    text: &str,
    enc: PositionEncoding,
) -> ScodeResult<Position> {
    let coords = DocCoords::new(text);
    line_col_to_lsp(pos, &coords, enc)
}

/// Batch byte-offset to LSP-position conversion reusing
/// scode-doc batch APIs (sorted inputs take one forward pass).
/// out is cleared and refilled.
pub fn batch_byte_to_lsp_positions(
    coords: &DocCoords,
    sorted_byte_offsets: &[u32],
    enc: PositionEncoding,
    out: &mut Vec<Position>,
) -> ScodeResult<()> {
    out.clear();
    match enc {
        PositionEncoding::Utf16 => {
            let mut lcs: Vec<LineCol> = Vec::with_capacity(sorted_byte_offsets.len());
            coords.batch_byte_to_line_col(sorted_byte_offsets, &mut lcs)?;
            out.reserve(lcs.len());
            for lc in lcs {
                out.push(Position {
                    line: lc.line,
                    character: lc.column_utf16,
                });
            }
            Ok(())
        }
        PositionEncoding::Utf8 => {
            let mut lcs: Vec<LineCol> = Vec::with_capacity(sorted_byte_offsets.len());
            coords.batch_byte_to_line_col(sorted_byte_offsets, &mut lcs)?;
            // Recompute byte columns via per-item byte lookup would
            // be a second pass; batch byte-to-line-col-byte is not
            // exposed, so derive column_byte from line starts.
            let starts = coords.line_starts();
            out.reserve(lcs.len());
            for (idx, lc) in lcs.iter().enumerate() {
                let byte = match sorted_byte_offsets.get(idx) {
                    Some(v) => *v,
                    None => 0,
                };
                let line_start = match starts.get(lc.line as usize) {
                    Some(v) => *v,
                    None => 0,
                };
                out.push(Position {
                    line: lc.line,
                    character: byte.saturating_sub(line_start),
                });
            }
            Ok(())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    fn pos(line: u32, col: u32) -> Position {
        Position {
            line,
            character: col,
        }
    }

    #[test]
    fn utf16_passthrough_and_utf8_differs_on_unicode() {
        let text = "a\u{e9}\u{1f980}b\nsecond\n";
        let coords = DocCoords::new(text);
        // LineCol col 3 utf16 = after crab (a=1, e-acute=1, crab=2) -> utf8 column 1+2+4=7
        let lc = LineCol::new(0, 4);
        let p16 = line_col_to_lsp(lc, &coords, PositionEncoding::Utf16).unwrap();
        assert_eq!(p16, pos(0, 4));
        let p8 = line_col_to_lsp(lc, &coords, PositionEncoding::Utf8).unwrap();
        assert_eq!(p8, pos(0, 7));
        assert_eq!(
            lsp_to_line_col(&p8, &coords, PositionEncoding::Utf8).unwrap(),
            lc
        );
        assert_eq!(
            lsp_to_line_col(&p16, &coords, PositionEncoding::Utf16).unwrap(),
            lc
        );
    }

    #[test]
    fn out_of_bounds_is_error_not_panic() {
        let coords = DocCoords::new("abc\n");
        assert!(line_col_to_lsp(LineCol::new(99, 0), &coords, PositionEncoding::Utf8).is_err());
        assert!(
            lsp_to_line_col(&pos(u32::MAX, u32::MAX), &coords, PositionEncoding::Utf8).is_err()
        );
        assert!(
            lsp_to_utf16_offset(&pos(0, 999), &coords, PositionEncoding::Utf16).is_err(),
            "utf16 passthrough must bounds-check against coords"
        );
        assert!(
            lsp_to_line_col(&pos(u32::MAX, u32::MAX), &coords, PositionEncoding::Utf16).is_err()
        );
        assert!(line_col_to_lsp(LineCol::new(99, 0), &coords, PositionEncoding::Utf16).is_err());
    }

    #[test]
    fn utf16_offset_fast_path_matches_checked_chain_and_bounds() {
        let text = "a\u{e9}\u{1f980}b\nsecond \u{4e2d}\n";
        let coords = DocCoords::new(text);
        for enc in [PositionEncoding::Utf16, PositionEncoding::Utf8] {
            for offset in 0..=coords.len_utf16() {
                let expected = coords
                    .utf16_to_line_col(offset)
                    .and_then(|lc| line_col_to_lsp(lc, &coords, enc));
                let got = utf16_offset_to_lsp(offset, &coords, enc);
                assert_eq!(
                    got.ok(),
                    expected.as_ref().ok().copied(),
                    "offset {offset} enc {enc:?}"
                );
                assert_eq!(
                    utf16_offset_to_lsp_fast(offset, &coords, enc).ok(),
                    expected.as_ref().ok().copied()
                );
            }
            assert!(utf16_offset_to_lsp(coords.len_utf16() + 1, &coords, enc).is_err());
            assert!(utf16_offset_to_lsp(u32::MAX, &coords, enc).is_err());
        }
    }

    #[test]
    fn inverted_lsp_range_rejected() {
        let coords = DocCoords::new("abc\ndef\n");
        let r = Range {
            start: pos(1, 0),
            end: pos(0, 2),
        };
        assert!(lsp_range_to_line_col_range(&r, &coords, PositionEncoding::Utf16).is_err());
    }

    #[test]
    fn batch_matches_per_item() {
        let text = "ab\ncde\nfghi\n";
        let coords = DocCoords::new(text);
        let offsets: Vec<u32> = (0..=text.len() as u32).collect();
        let mut out = Vec::new();
        batch_byte_to_lsp_positions(&coords, &offsets, PositionEncoding::Utf8, &mut out).unwrap();
        assert_eq!(out.len(), offsets.len());
        for (i, p) in out.iter().enumerate() {
            assert_eq!(p.line, coords.byte_to_line_col(i as u32).unwrap().line);
        }
    }

    proptest! {
        #[test]
        fn roundtrip_random_line_col_utf16(
            line in 0u32..5,
            col in 0u32..8,
        ) {
            let text = "abcdef\nghijkl\nmnopqr\nstuvwx\nyzabcd\n";
            let coords = DocCoords::new(text);
            let lc = LineCol::new(line, col);
            // utf-16 path is pure arithmetic mapping
            let p = line_col_to_lsp(lc, &coords, PositionEncoding::Utf16).unwrap();
            prop_assert_eq!(lsp_to_line_col(&p, &coords, PositionEncoding::Utf16).unwrap(), lc);
        }

        #[test]
        fn utf8_roundtrip_ascii(line in 0u32..5, col in 0u32..6) {
            let text = "abcdef\nghijkl\nmnopqr\nstuvwx\nyzabcd\n";
            let coords = DocCoords::new(text);
            let lc = LineCol::new(line, col);
            let p = line_col_to_lsp(lc, &coords, PositionEncoding::Utf8).unwrap();
            prop_assert_eq!(lsp_to_line_col(&p, &coords, PositionEncoding::Utf8).unwrap(), lc);
        }
    }
}
