//! Encoding detection, decoding and line endings (090 §7).
//!
//! Detection chain: BOM (UTF-8 / UTF-16 LE / BE) → strong UTF-16
//! no-BOM pattern (alternating zero bytes; plain UTF-8 validity
//! would accept UTF-16LE ASCII because NUL is valid UTF-8) → UTF-8
//! validity on a sample → `chardetng` guess → Latin-1. `chardetng`
//! 1.0 exposes no confidence score, so the confidence threshold is
//! approximated as "guess differs from the generic `windows-1252`
//! fallback" (with a `windows-1252` guess still honoured when the
//! 0x80–0x9F punctuation range is present). Decoded text is
//! EOL-normalised to `\n` (the Editor owns text that way; see
//! `references/nsh/.../editor/buffer.rs` lines 1–12) and [`encode`]
//! restores BOM plus the chosen EOL style, giving
//! `encode(decode(x)) == x` for valid inputs with a single dominant
//! EOL. Mixed-EOL inputs normalise to the dominant style on save.

use scode_proto::{EolKind, ErrorCode, ScodeError, ScodeResult};

/// Detected text encoding.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Encoding {
    /// Plain UTF-8.
    Utf8,
    /// UTF-8 with byte-order mark.
    Utf8Bom,
    /// UTF-16 little-endian (BOM or sniffed pattern).
    Utf16Le,
    /// UTF-16 big-endian (BOM or sniffed pattern).
    Utf16Be,
    /// Single-byte Latin-1 fallback (byte = code point, lossless).
    Latin1,
    /// `chardetng` guessed a specific encoding above the threshold;
    /// the label is kept in [`Decoded::guessed_label`].
    Guessed,
}

/// Line-ending style detected in a text.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Eol {
    /// `\n` only (also the default when no line ending is present).
    #[default]
    Lf,
    /// `\r\n` only.
    Crlf,
    /// `\r` only.
    Cr,
    /// More than one style present; save with the dominant style.
    Mixed,
}

impl Eol {
    /// The line-ending sequence for a concrete style; `Mixed`
    /// falls back to `"\n"` (use [`dominant_eol`] for the save style).
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Eol::Lf | Eol::Mixed => "\n",
            Eol::Crlf => "\r\n",
            Eol::Cr => "\r",
        }
    }

    /// Maps to the protocol type (`scode_proto::EolKind`).
    #[must_use]
    pub const fn to_proto(self) -> EolKind {
        match self {
            Eol::Lf => EolKind::Lf,
            Eol::Crlf => EolKind::CrLf,
            Eol::Cr => EolKind::Cr,
            Eol::Mixed => EolKind::Mixed,
        }
    }

    /// Maps from the protocol type.
    #[must_use]
    pub const fn from_proto(kind: EolKind) -> Self {
        match kind {
            EolKind::Lf => Eol::Lf,
            EolKind::CrLf => Eol::Crlf,
            EolKind::Cr => Eol::Cr,
            EolKind::Mixed => Eol::Mixed,
        }
    }
}

/// Counts of each line-ending style in `text`.
fn eol_counts(text: &str) -> (usize, usize, usize) {
    let bytes = text.as_bytes();
    let (mut lf, mut crlf, mut cr) = (0usize, 0usize, 0usize);
    let mut i = 0usize;
    while i < bytes.len() {
        match bytes[i] {
            b'\r' => {
                if bytes.get(i + 1) == Some(&b'\n') {
                    crlf = crlf.saturating_add(1);
                    i += 2;
                } else {
                    cr = cr.saturating_add(1);
                    i += 1;
                }
            }
            b'\n' => {
                lf = lf.saturating_add(1);
                i += 1;
            }
            _ => i += 1,
        }
    }
    (lf, crlf, cr)
}

/// Both EOL views from one pass over the counts (W8 #4: decode
/// previously scanned the text twice, once per view).
fn eol_from_counts(lf: usize, crlf: usize, cr: usize) -> (Eol, Eol) {
    let kinds = usize::from(lf > 0) + usize::from(crlf > 0) + usize::from(cr > 0);
    let detected = if kinds > 1 {
        Eol::Mixed
    } else if crlf > 0 {
        Eol::Crlf
    } else if cr > 0 {
        Eol::Cr
    } else {
        Eol::Lf
    };
    let dominant = if crlf > lf && crlf >= cr {
        Eol::Crlf
    } else if cr > lf && cr > crlf {
        Eol::Cr
    } else {
        Eol::Lf
    };
    (detected, dominant)
}

/// Detects the EOL style of `text`: `Lf` when there is no line
/// ending, the single style when only one occurs, else `Mixed`.
#[must_use]
pub fn detect_eol(text: &str) -> Eol {
    let (lf, crlf, cr) = eol_counts(text);
    eol_from_counts(lf, crlf, cr).0
}

/// The dominant (most frequent) concrete EOL style of `text`;
/// ties prefer LF, then CRLF, then CR. `Lf` for no line endings.
#[must_use]
pub fn dominant_eol(text: &str) -> Eol {
    let (lf, crlf, cr) = eol_counts(text);
    eol_from_counts(lf, crlf, cr).1
}

/// `text` with CRLF and lone CR normalised to LF (Editor semantics).
pub(crate) fn normalize_eol(text: &str) -> String {
    if !text.contains('\r') {
        return text.to_string();
    }
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find('\r') {
        out.push_str(&rest[..at]);
        out.push('\n');
        rest = &rest[at + 1..];
        if let Some(after) = rest.strip_prefix('\n') {
            rest = after;
        }
    }
    out.push_str(rest);
    out
}

/// Applies a concrete EOL style to LF-normalised text.
fn apply_eol(normalized: &str, eol: Eol) -> String {
    match eol {
        Eol::Lf | Eol::Mixed => normalized.to_string(),
        Eol::Crlf => normalized.replace('\n', "\r\n"),
        Eol::Cr => normalized.replace('\n', "\r"),
    }
}

/// UTF-16-no-BOM pattern on a leading sample: at least 4 pairs
/// have their zero byte on the same side (and none on the other)
/// covering at least 10% of sampled pairs. The W7 threshold was
/// 70%, which missed CJK/emoji texts whose multi-byte units
/// rarely contain a zero byte (W7 H2); real UTF-8/single-byte
/// text essentially never contains NUL bytes at all, so a clean
/// one-sided zero pattern is strong evidence at any density.
/// Texts below this density fall to scored candidates below.
fn sniff_utf16_no_bom(bytes: &[u8]) -> Option<Encoding> {
    if bytes.len() < 8 || !bytes.len().is_multiple_of(2) {
        return None;
    }
    let pairs = (bytes.len() / 2).min(2048);
    let (mut le, mut be) = (0usize, 0usize);
    for i in 0..pairs {
        let first = bytes[2 * i];
        let second = bytes[2 * i + 1];
        if second == 0 && first != 0 {
            le += 1;
        } else if first == 0 && second != 0 {
            be += 1;
        }
    }
    // Real text can contain a few code units with a zero byte on the
    // "wrong" side (e.g. U+0100/U+010D BE end in 00, LE ASCII units
    // start with 00), so tolerate a minority (<= 1/4 of the dominant
    // side) instead of requiring a perfectly clean split.
    if le >= 4 && le * 10 >= pairs && be * 4 <= le {
        Some(Encoding::Utf16Le)
    } else if be >= 4 && be * 10 >= pairs && le * 4 <= be {
        Some(Encoding::Utf16Be)
    } else {
        None
    }
}

fn is_valid_utf8_sample(bytes: &[u8]) -> bool {
    if std::str::from_utf8(bytes).is_ok() {
        return true;
    }
    match std::str::from_utf8(bytes) {
        Ok(_) => true,
        Err(e) => e.error_len().is_none() && e.valid_up_to() > 0,
    }
}

/// Per-char plausibility weight for decoded-candidate scoring
/// (W7 H2 fix): common scripts and ASCII score high, controls
/// and replacement chars score negatively.
fn char_weight(c: char) -> f32 {
    if matches!(c, '\t' | '\n' | '\r') {
        4.0
    } else if c.is_control() || c == '\u{FFFD}' {
        -5.0
    } else if ('\u{E000}'..='\u{F8FF}').contains(&c) {
        -3.0
    } else if c.is_ascii() {
        // ASCII outweighs script ranges: byte-swapped text decodes
        // to plausible-looking CJK (weight 3) but contains no real
        // ASCII words/spaces/newlines, which only the correct
        // endianness produces.
        4.0
    } else if is_common_script(c) {
        3.0
    } else {
        1.0
    }
}

fn is_common_script(c: char) -> bool {
    let u = c as u32;
    matches!(u,
        0x0100..=0x024F | 0x0370..=0x03FF | 0x0400..=0x04FF | 0x0590..=0x05FF
        | 0x0600..=0x06FF | 0x0750..=0x077F | 0x0900..=0x097F | 0x0980..=0x09FF
        | 0x0A00..=0x0A7F | 0x0B00..=0x0B7F | 0x0C00..=0x0C7F | 0x0D00..=0x0D7F
        | 0x0E00..=0x0E7F | 0x1100..=0x11FF | 0x1E00..=0x1EFF | 0x2000..=0x206F
        | 0x20A0..=0x20BF | 0x2100..=0x214F | 0x2190..=0x21FF | 0x2200..=0x22FF
        | 0x3000..=0x303F | 0x3040..=0x309F | 0x30A0..=0x30FF | 0x3100..=0x312F
        | 0x3400..=0x4DBF | 0x4E00..=0x9FFF | 0xA000..=0xAFFF | 0xAC00..=0xD7A3
        | 0xF900..=0xFAFF | 0xFF00..=0xFF60 | 0x1F000..=0x1FAFF | 0x20000..=0x2A6DF)
}

fn text_score(text: &str) -> f32 {
    if text.is_empty() {
        return -5.0;
    }
    let total: f32 = text.chars().map(char_weight).sum();
    total / text.chars().count() as f32
}

/// Scored UTF-16-no-BOM candidates (W7 H2): decode a leading
/// sample both ways; a candidate must decode without errors,
/// with at most 1% control chars, and beat both the other
/// endianness and the best single-byte interpretation by a
/// margin. Returns the winning endianness, if any.
fn scored_utf16_candidate(bytes: &[u8], single_byte_score: f32) -> Option<Encoding> {
    let sample_len = bytes.len().min(8192) & !1;
    if sample_len < 4 {
        return None;
    }
    let sample = &bytes[..sample_len];
    let mut scored: Vec<(Encoding, f32)> = Vec::new();
    for (kind, enc) in [
        (Encoding::Utf16Le, encoding_rs::UTF_16LE),
        (Encoding::Utf16Be, encoding_rs::UTF_16BE),
    ] {
        let (cow, _, had_errors) = enc.decode(sample);
        if had_errors {
            continue;
        }
        let total = cow.chars().count();
        if total == 0 {
            continue;
        }
        let controls = cow
            .chars()
            .filter(|c| c.is_control() && !matches!(c, '\t' | '\n' | '\r'))
            .count();
        if controls * 100 > total {
            continue;
        }
        scored.push((kind, text_score(&cow)));
    }
    scored.sort_by(|a, b| b.1.total_cmp(&a.1));
    let (best_kind, best_score) = *scored.first()?;
    let other_score = scored.get(1).map(|s| s.1).unwrap_or(-5.0);
    if best_score >= 1.0
        && best_score >= other_score + 0.15
        && best_score >= single_byte_score + 0.35
    {
        Some(best_kind)
    } else {
        None
    }
}

/// Detection result: kind, guessed label (for `Guessed`), BOM flag.
fn detect_inner(bytes: &[u8]) -> (Encoding, Option<String>, bool) {
    if bytes.starts_with(&[0xEF, 0xBB, 0xBF]) {
        return (Encoding::Utf8Bom, None, true);
    }
    if bytes.starts_with(&[0xFF, 0xFE]) {
        return (Encoding::Utf16Le, None, true);
    }
    if bytes.starts_with(&[0xFE, 0xFF]) {
        return (Encoding::Utf16Be, None, true);
    }
    if let Some(kind) = sniff_utf16_no_bom(bytes) {
        return (kind, None, false);
    }
    let sample_len = bytes.len().min(1024 * 1024);
    // Sample validity: an incomplete multi-byte char exactly at the
    // sample cap still counts as UTF-8 evidence (decode() confirms
    // lossiness over the full input) — but only when the sample was
    // actually truncated by the cap. An incomplete char at EOF of a
    // short input is invalid UTF-8 (e.g. short Latin-1 "caf\u{e9}"),
    // which must fall through to the scored/Latin-1 paths (W7 H2).
    let sample = &bytes[..sample_len];
    let sample_ok = std::str::from_utf8(sample).is_ok()
        || (bytes.len() > sample_len && is_valid_utf8_sample(sample));
    if sample_ok {
        // ASCII-heavy UTF-16 without a BOM is *valid* UTF-8 (its NUL
        // halves are U+0000), so the UTF-8 shortcut is not enough when
        // NUL bytes split cleanly across one side of the pairs: score
        // the UTF-16 candidates against Latin-1 first (H2).
        let probe = &sample[..sample.len().min(8192)];
        if bytes.len() >= 8 && bytes.len().is_multiple_of(2) && probe.contains(&0) {
            let latin1_score = {
                let total: f32 = probe.iter().map(|b| char_weight(char::from(*b))).sum();
                total / probe.len() as f32
            };
            if let Some(kind) = scored_utf16_candidate(bytes, latin1_score) {
                return (kind, None, false);
            }
        }
        return (Encoding::Utf8, None, false);
    }
    let mut detector = chardetng::EncodingDetector::new(chardetng::Iso2022JpDetection::Allow);
    detector.feed(bytes, true);
    let guessed = detector.guess(None, chardetng::Utf8Detection::Allow);
    let name = guessed.name();
    // W7 H2: scored UTF-16 candidates (CJK/emoji no-BOM texts the
    // zero-byte sniff misses) must beat the best single-byte
    // interpretation (Latin-1 or the chardetng guess) by a margin.
    {
        let prefix = &bytes[..bytes.len().min(8192)];
        let latin1_score = if prefix.is_empty() {
            -5.0
        } else {
            let total: f32 = prefix.iter().map(|b| char_weight(char::from(*b))).sum();
            total / prefix.len() as f32
        };
        let guessed_score = encoding_rs::Encoding::for_label(name.as_bytes())
            .map(|enc| {
                let (cow, _, _) = enc.decode(prefix);
                text_score(&cow)
            })
            .unwrap_or(f32::NEG_INFINITY);
        let single = latin1_score.max(guessed_score);
        if let Some(kind) = scored_utf16_candidate(bytes, single) {
            return (kind, None, false);
        }
    }
    match name {
        // A UTF-8 guess on bytes that are not valid UTF-8 over the
        // full input is a misdetect (short Latin-1 like "cafe" with
        // a high byte): fall through to lossless Latin-1.
        "UTF-8" => {
            if std::str::from_utf8(bytes).is_ok() {
                (Encoding::Utf8, None, false)
            } else {
                (Encoding::Latin1, None, false)
            }
        }
        "UTF-16LE" => (Encoding::Utf16Le, None, false),
        "UTF-16BE" => (Encoding::Utf16Be, None, false),
        "windows-1252" => {
            if bytes.iter().any(|b| (0x80..=0x9F).contains(b)) {
                (Encoding::Guessed, Some(name.to_string()), false)
            } else {
                (Encoding::Latin1, None, false)
            }
        }
        other => (Encoding::Guessed, Some(other.to_string()), false),
    }
}

/// Detects the encoding of `bytes` without decoding (090 §7 chain).
#[must_use]
pub fn detect(bytes: &[u8]) -> Encoding {
    detect_inner(bytes).0
}

/// A decoded text plus everything needed to re-encode it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Decoded {
    /// Decoded text, EOL-normalised to `\n`; invalid sequences are
    /// U+FFFD when `lossy` is set.
    pub text: String,
    /// Encoding it was decoded with.
    pub encoding: Encoding,
    /// Whether invalid input was replaced (saving then requires
    /// explicit consent — see [`encode_checked`]).
    pub lossy: bool,
    /// Whether the input carried a byte-order mark.
    pub bom: bool,
    /// EOL style detected in the original text.
    pub eol: Eol,
    /// Dominant concrete EOL style (save style for `Mixed` inputs).
    pub dominant_eol: Eol,
    /// `encoding_rs` label for `Encoding::Guessed`, else `None`.
    pub guessed_label: Option<String>,
}

impl Decoded {
    /// A plain UTF-8 `Decoded` for `text` (no BOM, LF, not lossy).
    #[must_use]
    pub fn new(text: impl Into<String>) -> Self {
        let text = text.into();
        let (lf, crlf, cr) = eol_counts(&text);
        let (eol, dominant) = eol_from_counts(lf, crlf, cr);
        Self {
            text: normalize_eol(&text),
            encoding: Encoding::Utf8,
            lossy: false,
            bom: false,
            eol,
            dominant_eol: dominant,
            guessed_label: None,
        }
    }
}

/// Decodes `bytes` per [`detect`]; never fails — invalid sequences
/// become U+FFFD with `lossy = true`, text is EOL-normalised.
#[must_use]
pub fn decode(bytes: &[u8]) -> Decoded {
    let (encoding, guessed_label, bom) = detect_inner(bytes);
    let (raw, lossy) = match encoding {
        Encoding::Utf8Bom => {
            let rest = bytes.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(bytes);
            match std::str::from_utf8(rest) {
                Ok(valid) => (valid.to_string(), false),
                Err(_) => (String::from_utf8_lossy(rest).into_owned(), true),
            }
        }
        Encoding::Utf8 => match std::str::from_utf8(bytes) {
            Ok(valid) => (valid.to_string(), false),
            Err(_) => (String::from_utf8_lossy(bytes).into_owned(), true),
        },
        Encoding::Utf16Le => decode_utf16(bytes, true, bom),
        Encoding::Utf16Be => decode_utf16(bytes, false, bom),
        Encoding::Latin1 => (bytes.iter().map(|b| char::from(*b)).collect(), false),
        Encoding::Guessed => {
            let label = guessed_label.clone().unwrap_or_else(|| "UTF-8".to_string());
            let enc =
                encoding_rs::Encoding::for_label(label.as_bytes()).unwrap_or(encoding_rs::UTF_8);
            let (cow, _, had_errors) = enc.decode(bytes);
            let mut text = cow.into_owned();
            if bom && let Some(stripped) = text.strip_prefix('\u{FEFF}') {
                text = stripped.to_string();
            }
            (text, had_errors)
        }
    };
    let (lf, crlf, cr) = eol_counts(&raw);
    let (eol, dominant) = eol_from_counts(lf, crlf, cr);
    Decoded {
        text: normalize_eol(&raw),
        encoding,
        lossy,
        bom,
        eol,
        dominant_eol: dominant,
        guessed_label,
    }
}

fn decode_utf16(bytes: &[u8], little_endian: bool, bom: bool) -> (String, bool) {
    let rest: &[u8] = if bom {
        if little_endian {
            bytes.strip_prefix(&[0xFF, 0xFE]).unwrap_or(bytes)
        } else {
            bytes.strip_prefix(&[0xFE, 0xFF]).unwrap_or(bytes)
        }
    } else {
        bytes
    };
    let enc = if little_endian {
        encoding_rs::UTF_16LE
    } else {
        encoding_rs::UTF_16BE
    };
    let (cow, _, had_errors) = enc.decode(rest);
    (cow.into_owned(), had_errors)
}

/// Re-encodes `decoded` with the chosen `eol` style (`Mixed` means
/// the decoded dominant style), restoring the BOM when present.
/// For `Latin1`, characters above U+00FF encode as `?` — decode of
/// real Latin-1 input never produces those, edited text might.
///
/// This infallible helper does NOT enforce the lossy-save gate:
/// saving code must call [`encode_checked`] with explicit
/// `allow_lossy` consent instead (W7 L8).
#[must_use]
pub fn encode(decoded: &Decoded, eol: Eol) -> Vec<u8> {
    let chosen = match eol {
        Eol::Mixed => {
            if decoded.dominant_eol == Eol::Mixed {
                Eol::Lf
            } else {
                decoded.dominant_eol
            }
        }
        concrete => concrete,
    };
    let styled = apply_eol(&normalize_eol(&decoded.text), chosen);
    let mut out: Vec<u8> = Vec::new();
    match decoded.encoding {
        Encoding::Utf8 => out.extend_from_slice(styled.as_bytes()),
        Encoding::Utf8Bom => {
            out.extend_from_slice(&[0xEF, 0xBB, 0xBF]);
            out.extend_from_slice(styled.as_bytes());
        }
        Encoding::Utf16Le | Encoding::Utf16Be => {
            let little = decoded.encoding == Encoding::Utf16Le;
            if decoded.bom {
                if little {
                    out.extend_from_slice(&[0xFF, 0xFE]);
                } else {
                    out.extend_from_slice(&[0xFE, 0xFF]);
                }
            }
            for unit in styled.encode_utf16() {
                let bytes = if little {
                    unit.to_le_bytes()
                } else {
                    unit.to_be_bytes()
                };
                out.extend_from_slice(&bytes);
            }
        }
        Encoding::Latin1 => {
            for ch in styled.chars() {
                out.push(u8::try_from(ch).unwrap_or(b'?'));
            }
        }
        Encoding::Guessed => {
            let label = decoded
                .guessed_label
                .clone()
                .unwrap_or_else(|| "UTF-8".to_string());
            let enc =
                encoding_rs::Encoding::for_label(label.as_bytes()).unwrap_or(encoding_rs::UTF_8);
            if decoded.bom {
                if label.eq_ignore_ascii_case("UTF-16LE") {
                    out.extend_from_slice(&[0xFF, 0xFE]);
                } else if label.eq_ignore_ascii_case("UTF-16BE") {
                    out.extend_from_slice(&[0xFE, 0xFF]);
                } else if label.eq_ignore_ascii_case("UTF-8") {
                    out.extend_from_slice(&[0xEF, 0xBB, 0xBF]);
                }
            }
            let (cow, _, _) = enc.encode(&styled);
            out.extend_from_slice(&cow);
        }
    }
    out
}

/// Checked encode for saving: a lossy decode requires explicit
/// `allow_lossy`, otherwise `E_ENCODING` (090 §7).
pub fn encode_checked(decoded: &Decoded, eol: Eol, allow_lossy: bool) -> ScodeResult<Vec<u8>> {
    if decoded.lossy && !allow_lossy {
        return Err(ScodeError::new(
            ErrorCode::Encoding,
            "saving a lossy document requires explicit allow_lossy consent \
             (invalid bytes would be replaced with U+FFFD)",
        ));
    }
    Ok(encode(decoded, eol))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn utf16_bytes(text: &str, little: bool, bom: bool) -> Vec<u8> {
        let mut out = Vec::new();
        if bom {
            out.extend_from_slice(if little { &[0xFF, 0xFE] } else { &[0xFE, 0xFF] });
        }
        for unit in text.encode_utf16() {
            out.extend_from_slice(&if little {
                unit.to_le_bytes()
            } else {
                unit.to_be_bytes()
            });
        }
        out
    }

    fn roundtrip(bytes: &[u8], expected: Encoding) {
        let decoded = decode(bytes);
        assert_eq!(decoded.encoding, expected, "{bytes:?}");
        assert!(!decoded.lossy, "{bytes:?}");
        assert_eq!(encode(&decoded, decoded.eol), bytes, "{bytes:?}");
    }

    #[test]
    fn utf8_and_bom_roundtrip() {
        roundtrip("héllo\nworld\n".as_bytes(), Encoding::Utf8);
        roundtrip(b"", Encoding::Utf8);
        let bom_only: &[u8] = &[0xEF, 0xBB, 0xBF];
        roundtrip(bom_only, Encoding::Utf8Bom);
        let decoded = decode(bom_only);
        assert!(decoded.bom);
        assert_eq!(decoded.text, "");
        let with_bom = b"\xEF\xBB\xBFhello\n";
        roundtrip(with_bom, Encoding::Utf8Bom);
    }

    #[test]
    fn utf16le_be_bom_and_surrogates_roundtrip() {
        // Single dominant EOL (CRLF) so encode(decode(x)) == x holds.
        let text = "a\u{1F600}b\r\nsecond\r\n";
        roundtrip(&utf16_bytes(text, true, true), Encoding::Utf16Le);
        roundtrip(&utf16_bytes(text, false, true), Encoding::Utf16Be);
        let decoded = decode(&utf16_bytes(text, true, true));
        assert!(decoded.bom);
        assert_eq!(decoded.text, "a\u{1F600}b\nsecond\n");
        assert_eq!(decoded.eol, Eol::Crlf);
        assert_eq!(decoded.dominant_eol, Eol::Crlf);
        // Mixed EOL decodes normalised and reports Mixed (byte
        // roundtrip is promised for single-style inputs; mixed
        // saves with the dominant style).
        let mixed = decode(&utf16_bytes("a\r\nb\n", true, true));
        assert_eq!(mixed.eol, Eol::Mixed);
        assert_eq!(mixed.dominant_eol, Eol::Lf);
        assert_eq!(mixed.text, "a\nb\n");
        // BOM-only UTF-16LE.
        roundtrip(&[0xFF, 0xFE], Encoding::Utf16Le);
    }

    #[test]
    fn utf16_no_bom_sniffed() {
        let bytes = utf16_bytes("hello world\nthis is ascii\n", true, false);
        assert_eq!(detect(&bytes), Encoding::Utf16Le);
        roundtrip(&bytes, Encoding::Utf16Le);
        let bytes_be = utf16_bytes("hello world\nthis is ascii\n", false, false);
        assert_eq!(detect(&bytes_be), Encoding::Utf16Be);
        roundtrip(&bytes_be, Encoding::Utf16Be);
    }

    #[test]
    fn latin1_roundtrip() {
        let bytes: &[u8] = b"caf\xe9 \xfc\n";
        let decoded = decode(bytes);
        assert_eq!(decoded.encoding, Encoding::Latin1);
        assert_eq!(decoded.text, "café ü\n");
        assert!(!decoded.lossy);
        assert_eq!(encode(&decoded, Eol::Lf), bytes);
    }

    #[test]
    fn invalid_bytes_lossy_and_checked_gate() {
        // UTF-8 validity is checked on a 1 MiB sample (090 §7): a
        // valid sample with an invalid tail decodes lossy over the
        // full input. (A short invalid byte string alone is not a
        // lossy fixture: single-byte guesses such as windows-1252
        // legitimately decode every byte.)
        let mut bytes = vec![b'a'; 1024 * 1024];
        bytes.push(0xFF);
        let decoded = decode(&bytes);
        assert_eq!(decoded.encoding, Encoding::Utf8);
        assert!(decoded.lossy, "{decoded:?}");
        assert!(decoded.text.contains('\u{FFFD}'), "{decoded:?}");
        let err = encode_checked(&decoded, Eol::Lf, false).unwrap_err();
        assert_eq!(err.code, ErrorCode::Encoding);
        let allowed = encode_checked(&decoded, Eol::Lf, true).unwrap();
        assert!(String::from_utf8_lossy(&allowed).contains('\u{FFFD}'));
        // Truncated UTF-16LE (odd trailing byte) is lossy too.
        let odd = decode(&[0xFF, 0xFE, 0x61, 0x00, 0x62]);
        assert_eq!(odd.encoding, Encoding::Utf16Le);
        assert!(odd.lossy, "{odd:?}");
        // Clean docs pass the gate without consent.
        let clean = decode(b"ok\n");
        assert!(encode_checked(&clean, Eol::Lf, false).is_ok());
    }

    #[test]
    fn eol_matrix_and_dominant() {
        assert_eq!(detect_eol("a\nb\n"), Eol::Lf);
        assert_eq!(detect_eol("a\r\nb\r\n"), Eol::Crlf);
        assert_eq!(detect_eol("a\rb\r"), Eol::Cr);
        assert_eq!(detect_eol("a\nb\r\nc\r"), Eol::Mixed);
        assert_eq!(detect_eol("no endings"), Eol::Lf);
        assert_eq!(dominant_eol("a\nb\nc\r\n"), Eol::Lf);
        assert_eq!(dominant_eol("a\r\nb\r\nc\n"), Eol::Crlf);
        assert_eq!(dominant_eol("a\rb\rc\n"), Eol::Cr);
        // CRLF and CR roundtrip through normalised text.
        roundtrip(b"a\r\nb\r\n", Encoding::Utf8);
        roundtrip(b"a\rb\r", Encoding::Utf8);
        let mixed = decode(b"a\nb\r\nc\r\n");
        assert_eq!(mixed.eol, Eol::Mixed);
        assert_eq!(mixed.dominant_eol, Eol::Crlf);
        assert_eq!(mixed.text, "a\nb\nc\n");
        assert_eq!(encode(&mixed, mixed.eol), b"a\r\nb\r\nc\r\n");
        // Chosen style overrides the detected one.
        let lf = decode(b"a\nb\n");
        assert_eq!(encode(&lf, Eol::Crlf), b"a\r\nb\r\n");
        assert_eq!(encode(&lf, Eol::Cr), b"a\rb\r");
    }

    #[test]
    fn guessed_windows1252_punctuation() {
        // Smart quotes are 0x93/0x94 in windows-1252.
        let mut decoded = Decoded::new("say \u{201C}hi\u{201D} ok");
        decoded.encoding = Encoding::Guessed;
        decoded.guessed_label = Some("windows-1252".to_string());
        let bytes = encode(&decoded, Eol::Lf);
        assert!(bytes.contains(&0x93) && bytes.contains(&0x94), "{bytes:?}");
        let back = decode(&bytes);
        assert_eq!(back.encoding, Encoding::Guessed, "{back:?}");
        assert_eq!(back.text, "say \u{201C}hi\u{201D} ok");
    }

    #[test]
    fn proto_eol_mapping() {
        assert_eq!(Eol::Crlf.to_proto(), EolKind::CrLf);
        assert_eq!(Eol::from_proto(EolKind::Mixed), Eol::Mixed);
        assert_eq!(Eol::Cr.as_str(), "\r");
    }

    #[test]
    fn utf16_no_bom_cjk_emoji_roundtrip() {
        // H2: no-BOM UTF-16 with CJK/emoji must not fall through to a
        // single-byte guess (mojibake + wrong EOL on re-encode).
        for (text, little) in [
            (
                "中文測試日本語テスト emoji \u{1F600}\nsecond line 中文\n",
                true,
            ),
            (
                "中文測試日本語テスト emoji \u{1F600}\nsecond line 中文\n",
                false,
            ),
            ("中文測試這是中文文本內容\n中文測試\n", true),
            ("中文測試這是中文文本內容\n中文測試\n", false),
            (
                "\u{1F600}\u{1F603}\u{1F604} emoji only line\nmore emoji \u{1F601}\n",
                true,
            ),
            (
                "\u{1F600}\u{1F603}\u{1F604} emoji only line\nmore emoji \u{1F601}\n",
                false,
            ),
        ] {
            let bytes = utf16_bytes(text, little, false);
            let decoded = decode(&bytes);
            let expected = if little {
                Encoding::Utf16Le
            } else {
                Encoding::Utf16Be
            };
            assert_eq!(decoded.encoding, expected, "{text:?} le={little}");
            assert!(!decoded.lossy, "{text:?} le={little}");
            assert_eq!(decoded.text, text, "{text:?} le={little}");
            assert_eq!(encode(&decoded, decoded.eol), bytes, "{text:?} le={little}");
        }
    }

    #[test]
    fn utf16_no_bom_ascii_heavy_with_wide_latin_roundtrip() {
        // H2 extension: a few U+0100/U+010D code units put a zero on the
        // "wrong" side of the pair split; a minority must not defeat
        // detection. The ASCII words also make the blob valid UTF-8
        // (NUL halves), so the UTF-8 shortcut must score first.
        let text = "plain ascii words mixed \u{4f60}\u{597d} with U+0100 \u{0100} and \u{010d}";
        for little in [true, false] {
            let bytes = utf16_bytes(text, little, false);
            let decoded = decode(&bytes);
            assert_eq!(
                decoded.encoding,
                if little {
                    Encoding::Utf16Le
                } else {
                    Encoding::Utf16Be
                },
                "little={little}"
            );
            assert_eq!(decoded.text, text, "little={little}");
            assert!(!decoded.lossy);
            assert_eq!(encode(&decoded, decoded.dominant_eol), bytes);
        }
    }

    #[test]
    fn short_latin1_high_byte_is_not_lossy_utf8() {
        // H2: short Latin-1 ending in a high byte must not be taken
        // as UTF-8 (lossy) on a charset-detector guess.
        for (bytes, text) in [
            (&b"caf\xe9"[..], "caf\u{e9}"),
            (&b"r\xe9sum\xe9"[..], "r\u{e9}sum\u{e9}"),
        ] {
            let decoded = decode(bytes);
            assert_eq!(decoded.encoding, Encoding::Latin1, "{bytes:?}");
            assert!(!decoded.lossy, "{bytes:?}");
            assert_eq!(decoded.text, text, "{bytes:?}");
            assert_eq!(encode(&decoded, Eol::Lf), bytes, "{bytes:?}");
        }
    }
}
