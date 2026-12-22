#![forbid(unsafe_code)]
#![deny(missing_docs)]

//! Rope-backed shadow document mirror, fast diffing, UTF-16/byte/line
//! coordinate mapping, and the `DocSync` state machine.
//!
//! The Editor owns the buffer; this crate mirrors it (`ShadowDoc`)
//! for diffing, revision tracking and LSP-coordinate conversion
//! without ever becoming a second text engine. Public failures are
//! `ScodeResult` (`E_PARSE`/`E_CONFLICT`) — invalid offsets, char
//! boundary splits, surrogate splits and inverted ranges are errors,
//! never panics.

/// UTF-8 byte / char / UTF-16 / line-coordinate mapping.
pub mod coords;
/// Multi-tier diff engine and edit application.
pub mod diff;
/// Fast content hashing and the large-file block index.
pub mod hash;
/// Shadow document mirror and the DocSync state machine.
pub mod shadow;

pub use coords::{
    DocCoords, TextScan, byte_to_line_col, byte_to_line_col_byte, byte_to_utf16,
    byte_to_utf16_in_str, count_exotic_breaks_rope, count_exotic_breaks_str, detect_eol_rope,
    detect_eol_str, is_ascii_fast, is_byte_char_boundary, is_exotic_line_break,
    line_col_byte_to_byte, line_col_to_byte, line_starts_for_rope, line_starts_for_str,
    rope_equals_str, rope_is_ascii, scan_rope, scan_str, utf16_len_str, utf16_to_byte,
    utf16_to_byte_clamped, utf16_to_byte_in_str,
};
pub use diff::{
    DiffResult, DiffScratch, apply_byte_edits_to_rope, apply_byte_edits_to_string,
    apply_edits_to_rope, apply_edits_to_string, apply_utf16_edits_to_rope,
    convert_byte_edits_to_utf16, diff_ropes, diff_ropes_with_line_starts, diff_strs,
};
pub use hash::{
    BlockHash, BlockHashIndex, FastHasher64, hash_bytes, hash_rope, hash_rope_range,
    try_hash_rope_range,
};
pub use ropey::{Rope, RopeSlice};
pub use shadow::{DocMetrics, DocSnapshot, PendingLocalEcho, ShadowDoc};
