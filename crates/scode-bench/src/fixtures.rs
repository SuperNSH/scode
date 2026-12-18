//! Deterministic synthetic fixtures (PRD 100 §4).
//!
//! Every generator is a pure function of its arguments: no wall clock, no
//! ambient randomness, no external crates. The PRNG is SplitMix64
//! implemented here. `rust_lines` / `mixed_unicode` / `crlf_document` derive
//! each line from its line index, so smaller fixtures are prefixes of larger
//! ones with the same parameters.

/// SplitMix64 PRNG: tiny, fast, and fully deterministic for a given seed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SplitMix64 {
    state: u64,
}

impl SplitMix64 {
    pub fn new(seed: u64) -> Self {
        Self { state: seed }
    }

    /// Advance the state and return the next 64-bit value.
    pub fn next_u64(&mut self) -> u64 {
        self.state = self.state.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.state;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    /// Value in `0..bound` (`0` when `bound == 0`), from the high bits of
    /// the next output (Lemire-style); deterministic, no modulo bias of
    /// consequence at fixture scale.
    pub fn next_usize(&mut self, bound: usize) -> usize {
        if bound == 0 {
            return 0;
        }
        ((u128::from(self.next_u64()) * bound as u128) >> 64) as usize
    }

    /// Pick an element of a non-empty slice; `None` iff empty.
    pub fn pick<'a, T>(&mut self, items: &'a [T]) -> Option<&'a T> {
        if items.is_empty() {
            None
        } else {
            Some(&items[self.next_usize(items.len())])
        }
    }
}

impl Default for SplitMix64 {
    fn default() -> Self {
        Self::new(0)
    }
}

/// Largest char boundary `<= offset` in `text` (clamped to `text.len()`).
pub fn floor_char_boundary(text: &str, offset: usize) -> usize {
    let mut off = offset.min(text.len());
    while off > 0 && !text.is_char_boundary(off) {
        off -= 1;
    }
    off
}

/// Realistic Rust source with exactly `line_count` lines (each terminated by
/// `\n`, so `text.lines().count() == line_count`). Repeating 12-line blocks
/// of imports, doc comments, structs, impls, functions, and match arms give
/// roughly 40-70 bytes/line at 1k/10k/100k lines. Deterministic in the line
/// index alone.
pub fn rust_lines(line_count: usize) -> String {
    let mut out = String::with_capacity(line_count.saturating_mul(56));
    for i in 0..line_count {
        let line = match i % 12 {
            0 => format!(
                "//! Fixture module {i}: generated deterministic Rust source for benchmarks."
            ),
            1 => "use std::collections::{BTreeMap, HashMap, HashSet};".to_string(),
            2 => format!("/// Public record type {i} used by the synthetic benchmark corpus."),
            3 => "#[derive(Debug, Clone, PartialEq, Eq, Hash)]".to_string(),
            4 => format!("pub struct FixtureRecord{i} {{ id: u64, label: String, score: f64 }}"),
            5 => format!(
                "impl FixtureRecord{i} {{ pub fn new(id: u64) -> Self {{ Self {{ id, label: String::new(), score: 0.0 }} }} }}"
            ),
            6 => format!("pub fn process_record_{i}(input: &str) -> usize {{ input.len() }}"),
            7 => "    match input.trim() { \"\" => 0, \"ready\" => 1, _ => input.len(), }"
                .to_string(),
            8 => {
                format!("// NOTE(fixture): deterministic line {i} intentionally repeats patterns.")
            }
            9 => format!(
                "pub const FIXTURE_{i}: u64 = {};",
                (i as u64).wrapping_mul(31)
            ),
            10 => String::new(),
            _ => {
                format!("    let checksum_{i} = ({i} as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15);")
            }
        };
        out.push_str(&line);
        out.push('\n');
    }
    out
}

/// Code fixture of exactly `target_bytes` bytes (ASCII, so byte truncation
/// lands on a char boundary; the final line may be cut mid-line, which is
/// deliberate for exact-size fixtures). Built by repeating a 1,024-line
/// block, so smaller sizes are prefixes of larger ones.
pub fn sized_code(target_bytes: usize) -> String {
    if target_bytes == 0 {
        return String::new();
    }
    let block = rust_lines(1024);
    let mut out = String::with_capacity(target_bytes);
    while out.len() < target_bytes {
        out.push_str(&block);
    }
    out.truncate(target_bytes);
    out
}

/// Mixed-Unicode fixture with exactly `line_count` lines
/// (`text.lines().count() == line_count`): ASCII mixed with CJK, 4-byte
/// emoji, combining marks (`e` + U+0301, `n` + U+0308), and an LF/CRLF mix
/// (every third line ends CRLF; the last line ends LF).
pub fn mixed_unicode(line_count: usize) -> String {
    let mut out = String::with_capacity(line_count.saturating_mul(96));
    for i in 0..line_count {
        out.push_str(&format!(
            "fn sample_{i}() -> &'static str {{ \"plain ASCII text\" }} // \u{4f60}\u{597d}\u{4e16}\u{754c}\u{4e2d}\u{6587}\u{6d4b}\u{8bd5} \u{1f600}\u{1f680} cafe\u{301} nai\u{308}ve"
        ));
        if i + 1 < line_count && i % 3 == 2 {
            out.push_str("\r\n");
        } else {
            out.push('\n');
        }
    }
    out
}

/// One real code line end: every line (including the last) ends with CRLF.
/// `text.lines().count() == line_count`; there are no bare LF or CR bytes.
pub fn crlf_document(line_count: usize) -> String {
    let mut out = String::with_capacity(line_count.saturating_mul(62));
    for i in 0..line_count {
        out.push_str(&format!(
            "line {i}: deterministic CRLF fixture content for parsing tests\r\n"
        ));
    }
    out
}

/// Single-line JSON of exactly `target_bytes` bytes for `target_bytes`
/// comfortably above the template overhead (all specified sizes such as
/// 1 MB / 5 MB qualify): a `{"fixture":...,"items":[0,1,2,...,"xxx"]}`
/// array of numbers with a final short pad string. Contains no `\n` or
/// `\r`. For tiny targets below the overhead the result is a truncated
/// minimal object and may not be valid JSON.
pub fn single_line_json(target_bytes: usize) -> String {
    if target_bytes == 0 {
        return String::new();
    }
    let prefix = "{\"fixture\":\"scode-bench\",\"scenario\":\"single_line_json\",\"items\":[";
    let tail = "\"]}";
    if target_bytes < prefix.len() + tail.len() {
        // Small-target fallback: a data string sized to fit exactly.
        let p2 = "{\"data\":\"";
        let s2 = "\",\"n\":0}";
        if target_bytes >= p2.len() + s2.len() {
            let mut out = String::with_capacity(target_bytes);
            out.push_str(p2);
            out.push_str(&"x".repeat(target_bytes - p2.len() - s2.len()));
            out.push_str(s2);
            return out;
        }
        let minimal = "{\"a\":0}";
        return minimal[..target_bytes.min(minimal.len())].to_string();
    }

    let mut out = String::with_capacity(target_bytes);
    out.push_str(prefix);
    let mut id: u64 = 0;
    loop {
        let candidate = id.to_string();
        let sep = if id == 0 { 0 } else { 1 };
        // Reserve room for the final pad element (its comma + opening
        // quote + closing `" ] }` tail) so the exact-size invariant holds
        // after the loop: after any pushed number,
        // `out.len() + 2 + tail.len() <= target` (comma and opening quote).
        if out.len() + sep + candidate.len() + 2 + tail.len() > target_bytes {
            break;
        }
        if sep == 1 {
            out.push(',');
        }
        out.push_str(&candidate);
        id += 1;
    }
    let comma = if id == 0 { 0 } else { 1 };
    // Final element: comma (if any) + opening quote + pad + tail.
    let pad_len = target_bytes - out.len() - comma - 1 - tail.len();
    if comma == 1 {
        out.push(',');
    }
    out.push('"');
    out.push_str(&"x".repeat(pad_len));
    out.push_str(tail);
    debug_assert_eq!(out.len(), target_bytes);
    out
}

pub fn find_fixture_text(lines: usize, target_bytes: usize) -> String {
    assert!(lines > 0, "find fixture needs at least one line");
    assert!(
        target_bytes >= lines.saturating_mul(16),
        "find fixture needs at least 16 bytes per line"
    );
    let base = target_bytes / lines;
    let extra = target_bytes % lines;
    let mut out = String::with_capacity(target_bytes);
    let needle = "needle12345 ";
    for i in 0..lines {
        let len = base + usize::from(i < extra);
        let content_len = len - 1;
        if i % 10 == 9 {
            out.push_str(needle);
            for _ in needle.len()..content_len {
                out.push('x');
            }
        } else {
            out.push_str("filler ");
            for _ in "filler ".len()..content_len {
                out.push('x');
            }
        }
        out.push('\n');
    }
    debug_assert_eq!(out.len(), target_bytes);
    debug_assert_eq!(out.lines().count(), lines);
    out
}

/// One step of a synthetic typing trace.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TraceStep {
    /// Byte offset in the document at which the step applies. For
    /// [`TraceStepKind::Jump`] this equals the jump target.
    pub offset: usize,
    pub kind: TraceStepKind,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TraceStepKind {
    /// Insert one character at `offset`.
    InsertChar(char),
    /// Delete the character before `offset`.
    Backspace,
    /// Paste a whole word (with trailing space) at `offset`.
    PasteWord(String),
    /// Insert a line break at `offset`.
    SplitLine,
    /// Move the cursor to the target offset; text unchanged.
    Jump(usize),
    /// Occasional multi-edit burst (e.g. a formatting snippet) at `offset`.
    FormatBurst(String),
}

impl TraceStep {
    pub fn new(offset: usize, kind: TraceStepKind) -> Self {
        Self { offset, kind }
    }

    /// Apply this step to `doc`. The offset is clamped to `doc.len()` and
    /// snapped down to a char boundary, so replaying a generated trace can
    /// never panic on stale offsets.
    pub fn apply(&self, doc: &mut String) {
        let off = floor_char_boundary(doc, self.offset);
        match &self.kind {
            TraceStepKind::InsertChar(ch) => doc.insert(off, *ch),
            TraceStepKind::Backspace => {
                if off > 0
                    && let Some((prev, prev_ch)) = doc[..off].char_indices().next_back()
                {
                    doc.replace_range(prev..prev + prev_ch.len_utf8(), "");
                }
            }
            TraceStepKind::PasteWord(text) | TraceStepKind::FormatBurst(text) => {
                doc.insert_str(off, text)
            }
            TraceStepKind::SplitLine => doc.insert(off, '\n'),
            TraceStepKind::Jump(_) => {}
        }
    }
}

const TRACE_WORDS: &[&str] = &[
    "alpha", "bravo", "charlie", "delta", "echo", "foxtrot", "golf", "hotel", "india", "juliet",
    "kilo", "lima", "mike", "november", "oscar", "papa",
];
const TRACE_CHARS: &[u8] = b"abcdefghijklmnopqrstuvwxyz0123456789 ";
const TRACE_FORMATS: &[&str] = &[
    "let formatted = true;\n",
    "    }\n",
    "x = x + 1;\n",
    "// formatted by a synthetic format burst\n",
    "());\n",
];

fn random_boundary(rng: &mut SplitMix64, text: &str) -> usize {
    floor_char_boundary(text, rng.next_usize(text.len() + 1))
}

/// Deterministic typing trace over `base`: a seeded mix of single-char
/// inserts (~45%), backspaces (~15%), word pastes (~15%), line splits (~8%),
/// mid-file jumps (~10%), end-of-file typing (the cursor starts at EOF and
/// inserts at EOF type there), and occasional format bursts (~7%).
/// Every step's offset is a valid char boundary in the document as it exists
/// at that point in the replay, and [`TraceStep::apply`] replays it exactly.
pub fn generate_typing_trace(base: &str, steps: usize, seed: u64) -> Vec<TraceStep> {
    let mut rng = SplitMix64::new(seed);
    let mut doc = base.to_string();
    let mut cursor = doc.len();
    let mut out = Vec::with_capacity(steps);

    for _ in 0..steps {
        let roll = rng.next_usize(100);
        let kind = if roll < 45 {
            let b = TRACE_CHARS[rng.next_usize(TRACE_CHARS.len())];
            TraceStepKind::InsertChar(b as char)
        } else if roll < 60 && cursor > 0 {
            TraceStepKind::Backspace
        } else if roll < 60 {
            let b = TRACE_CHARS[rng.next_usize(TRACE_CHARS.len())];
            TraceStepKind::InsertChar(b as char)
        } else if roll < 75 {
            let word = rng.pick(TRACE_WORDS).copied().unwrap_or("synthetic");
            TraceStepKind::PasteWord(format!("{word} "))
        } else if roll < 83 {
            TraceStepKind::SplitLine
        } else if roll < 93 {
            TraceStepKind::Jump(random_boundary(&mut rng, &doc))
        } else {
            let snippet = rng.pick(TRACE_FORMATS).copied().unwrap_or("");
            TraceStepKind::FormatBurst(snippet.to_string())
        };

        let offset = match &kind {
            TraceStepKind::Jump(target) => *target,
            _ => cursor,
        };
        let step = TraceStep::new(offset, kind);

        // Advance the simulated cursor the way an editor would.
        cursor = match &step.kind {
            TraceStepKind::InsertChar(ch) => offset + ch.len_utf8(),
            TraceStepKind::PasteWord(text) | TraceStepKind::FormatBurst(text) => {
                offset + text.len()
            }
            TraceStepKind::SplitLine => offset + 1,
            TraceStepKind::Backspace => match doc[..offset].char_indices().next_back() {
                Some((prev, _)) => prev,
                None => offset,
            },
            TraceStepKind::Jump(target) => *target,
        };

        step.apply(&mut doc);
        out.push(step);
    }
    out
}

/// `count` byte offsets into `text`, sorted ascending, each on a char
/// boundary (duplicates allowed), drawn deterministically from `seed`
/// (e.g. 5,000 positions simulating a diagnostics storm). For empty `text`
/// every position is `0`.
pub fn generate_sorted_positions(text: &str, count: usize, seed: u64) -> Vec<usize> {
    if count == 0 {
        return Vec::new();
    }
    let mut boundaries: Vec<usize> = text.char_indices().map(|(i, _)| i).collect();
    boundaries.push(text.len());
    let mut rng = SplitMix64::new(seed);
    let mut out: Vec<usize> = (0..count)
        .map(|_| boundaries[rng.next_usize(boundaries.len())])
        .collect();
    out.sort_unstable();
    out
}

/// UTF-16LE bytes for `text`, truncated down to an even length of at
/// most `target_bytes` (never splits a surrogate pair's byte order;
/// the final odd byte is dropped when `target_bytes` is odd).
/// Used by the encoding-detection scenario, which needs an exact
/// byte-size UTF-16LE fixture alongside the UTF-8 one.
pub fn utf16le_bytes(text: &str, target_bytes: usize) -> Vec<u8> {
    let mut out: Vec<u8> = Vec::with_capacity(target_bytes.min(text.len().saturating_mul(2)));
    for unit in text.encode_utf16() {
        out.extend_from_slice(&unit.to_le_bytes());
        if out.len() >= target_bytes {
            break;
        }
    }
    out.truncate(target_bytes - (target_bytes % 2));
    out
}

pub const REPLAY_MIB: usize = 1024 * 1024;
pub const REPLAY_TAB_COUNT: usize = 100;
pub const REPLAY_TAB_WIDTH: usize = 64;
pub const REPLAY_CASES: [(usize, usize); 5] = [
    (128 * 1024, 64),
    (REPLAY_MIB, 64),
    (10 * REPLAY_MIB, 64),
    (10 * REPLAY_MIB, 1024),
    (10 * REPLAY_MIB, 10 * REPLAY_MIB),
];

pub fn replay_fixture_name(size: usize, width: usize) -> String {
    format!("edit-{size}-{width}.js")
}

pub fn replay_tab_name(index: usize) -> String {
    format!("tabs/tab-{index:03}.js")
}

pub fn replay_fixture_bytes(size: usize, width: usize) -> Vec<u8> {
    assert!(width > 0, "replay fixture width must be non-zero");
    assert_eq!(
        size % width,
        0,
        "replay fixture size must be a width multiple"
    );
    if size == 0 {
        return Vec::new();
    }
    let mut line = Vec::with_capacity(width - 1);
    line.extend_from_slice(b"let value = 1; // ");
    line.resize(width - 1, b'x');
    line.truncate(width - 1);
    let block_lines = (512).min(size / width);
    let mut block = Vec::with_capacity(block_lines * width);
    for _ in 0..block_lines {
        block.extend_from_slice(&line);
        block.push(b'\n');
    }
    let mut out = Vec::with_capacity(size);
    let full = size / block.len();
    let extra = size % block.len();
    for _ in 0..full {
        out.extend_from_slice(&block);
    }
    out.extend_from_slice(&block[..extra]);
    if let Some(last) = out.last_mut() {
        *last = b' ';
    }
    debug_assert_eq!(out.len(), size);
    out
}

pub fn replay_fixture(size: usize, width: usize) -> String {
    String::from_utf8(replay_fixture_bytes(size, width)).expect("replay fixtures are ASCII")
}

pub fn replay_tab_fixture_bytes(index: usize, size: usize, width: usize) -> Vec<u8> {
    let mut bytes = replay_fixture_bytes(size, width);
    let tag = format!("{index:03}");
    assert!(bytes.len() >= 23, "tab fixture must cover offset 20");
    bytes[20..23].copy_from_slice(tag.as_bytes());
    bytes
}

pub fn replay_rows(size: usize, width: usize) -> Vec<usize> {
    assert!(width > 0 && size > 0);
    let rows = size / width;
    let mut out = vec![0usize, rows / 2, rows - 1];
    out.sort_unstable();
    out.dedup();
    out
}

pub fn sha256_hex(data: &[u8]) -> String {
    const K: [u32; 64] = [
        0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4,
        0xab1c5ed5, 0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe,
        0x9bdc06a7, 0xc19bf174, 0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f,
        0x4a7484aa, 0x5cb0a9dc, 0x76f988da, 0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7,
        0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967, 0x27b70a85, 0x2e1b2138, 0x4d2c6dfc,
        0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85, 0xa2bfe8a1, 0xa81a664b,
        0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070, 0x19a4c116,
        0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
        0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7,
        0xc67178f2,
    ];
    let mut h: [u32; 8] = [
        0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab,
        0x5be0cd19,
    ];
    let bit_len = (data.len() as u64).wrapping_mul(8);
    let mut padded = Vec::with_capacity((data.len() + 9).div_ceil(64) * 64);
    padded.extend_from_slice(data);
    padded.push(0x80);
    while padded.len() % 64 != 56 {
        padded.push(0);
    }
    padded.extend_from_slice(&bit_len.to_be_bytes());
    for chunk in padded.as_chunks::<64>().0 {
        let mut w = [0u32; 64];
        for i in 0..16 {
            w[i] = u32::from_be_bytes([
                chunk[i * 4],
                chunk[i * 4 + 1],
                chunk[i * 4 + 2],
                chunk[i * 4 + 3],
            ]);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16]
                .wrapping_add(s0)
                .wrapping_add(w[i - 7])
                .wrapping_add(s1);
        }
        let (mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut hh) =
            (h[0], h[1], h[2], h[3], h[4], h[5], h[6], h[7]);
        for i in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ ((!e) & g);
            let t1 = hh
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(K[i])
                .wrapping_add(w[i]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let t2 = s0.wrapping_add(maj);
            hh = g;
            g = f;
            f = e;
            e = d.wrapping_add(t1);
            d = c;
            c = b;
            b = a;
            a = t1.wrapping_add(t2);
        }
        h[0] = h[0].wrapping_add(a);
        h[1] = h[1].wrapping_add(b);
        h[2] = h[2].wrapping_add(c);
        h[3] = h[3].wrapping_add(d);
        h[4] = h[4].wrapping_add(e);
        h[5] = h[5].wrapping_add(f);
        h[6] = h[6].wrapping_add(g);
        h[7] = h[7].wrapping_add(hh);
    }
    let mut out = String::with_capacity(64);
    for word in h {
        out.push_str(&format!("{word:08x}"));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splitmix64_matches_reference_sequence() {
        // Reference first output of SplitMix64 with seed 0.
        let mut rng = SplitMix64::new(0);
        assert_eq!(rng.next_u64(), 0xE220_A839_7B1D_CDAF);
        let mut a = SplitMix64::new(42);
        let mut b = SplitMix64::new(42);
        for _ in 0..16 {
            assert_eq!(a.next_u64(), b.next_u64());
        }
        let mut c = SplitMix64::new(7);
        for _ in 0..1_000 {
            assert!(c.next_usize(10) < 10);
        }
        assert_eq!(SplitMix64::new(1).next_usize(0), 0);
        assert!(SplitMix64::new(1).pick::<u8>(&[]).is_none());
    }

    #[test]
    fn rust_lines_counts_determinism_and_density() {
        assert_eq!(rust_lines(0), "");
        assert_eq!(rust_lines(1).lines().count(), 1);
        let a = rust_lines(10_000);
        let b = rust_lines(10_000);
        assert_eq!(a, b);
        assert_eq!(a.lines().count(), 10_000);
        let per_line = a.len() as f64 / 10_000.0;
        assert!(
            (40.0..=70.0).contains(&per_line),
            "bytes/line at 10k = {per_line:.1}"
        );
        // Prefix property: the 1k fixture is a prefix of the 10k fixture.
        assert!(a.starts_with(&rust_lines(1_000)));
        for n in [1_000usize, 100_000] {
            let text = rust_lines(n);
            assert_eq!(text.lines().count(), n);
            let density = text.len() as f64 / n as f64;
            assert!(
                (40.0..=70.0).contains(&density),
                "bytes/line at {n} = {density:.1}"
            );
        }
    }

    #[test]
    fn sized_code_exact_lengths_and_prefix() {
        for target in [0usize, 1, 100, 65_536, 262_144, 1_000_000] {
            assert_eq!(sized_code(target).len(), target, "target {target}");
        }
        assert!(sized_code(200_000).starts_with(&sized_code(100_000)));
        assert_eq!(sized_code(123_456), sized_code(123_456));
    }

    #[test]
    fn mixed_unicode_content_and_lines() {
        assert_eq!(mixed_unicode(0), "");
        let text = mixed_unicode(1_000);
        assert_eq!(text, mixed_unicode(1_000));
        assert_eq!(text.lines().count(), 1_000);
        assert!(text.contains('\u{4f60}'), "CJK present");
        assert!(text.contains('\u{1f600}'), "4-byte emoji present");
        assert_eq!('\u{1f600}'.len_utf8(), 4);
        assert!(text.contains('\u{301}'), "combining mark present");
        assert!(text.contains("\r\n"), "CRLF present");
        assert!(text.contains("plain ASCII"), "ASCII present");
        // No bare CR exists outside CRLF pairs.
        assert!(!text.replace("\r\n", "").contains('\r'));
    }

    #[test]
    fn crlf_document_is_all_crlf() {
        assert_eq!(crlf_document(0), "");
        let text = crlf_document(1_000);
        assert_eq!(text.lines().count(), 1_000);
        assert!(text.ends_with("\r\n"));
        let stripped = text.replace("\r\n", "");
        assert!(!stripped.contains('\n') && !stripped.contains('\r'));
        assert_eq!(text.matches("\r\n").count(), 1_000);
    }

    #[test]
    fn single_line_json_exact_valid_and_unbroken() {
        for target in [128usize, 65_536, 1_000_000, 5_000_000] {
            let json = single_line_json(target);
            assert_eq!(json.len(), target, "target {target}");
            assert!(
                !json.contains('\n') && !json.contains('\r'),
                "target {target}"
            );
            let value: serde_json::Value =
                serde_json::from_str(&json).unwrap_or_else(|e| panic!("target {target}: {e}"));
            let obj = value.as_object().unwrap();
            assert_eq!(obj["fixture"], "scode-bench");
            assert!(obj["items"].is_array());
        }
        assert_eq!(single_line_json(0), "");
        assert_eq!(single_line_json(1_000_000), single_line_json(1_000_000));
    }

    #[test]
    fn typing_trace_deterministic_valid_and_complete() {
        let base = rust_lines(200);
        let a = generate_typing_trace(&base, 2_000, 42);
        let b = generate_typing_trace(&base, 2_000, 42);
        assert_eq!(a, b);
        let c = generate_typing_trace(&base, 2_000, 43);
        assert_ne!(a, c);
        assert_eq!(generate_typing_trace(&base, 0, 42).len(), 0);

        // Replay: every offset must be usable at its step, and all kinds occur.
        let mut doc = base.clone();
        let (mut ins, mut back, mut paste, mut split, mut jump, mut fmt) =
            (false, false, false, false, false, false);
        for step in &a {
            assert!(step.offset <= doc.len(), "offset past end: {step:?}");
            assert!(doc.is_char_boundary(step.offset), "non-boundary: {step:?}");
            match &step.kind {
                TraceStepKind::InsertChar(_) => ins = true,
                TraceStepKind::Backspace => back = true,
                TraceStepKind::PasteWord(_) => paste = true,
                TraceStepKind::SplitLine => split = true,
                TraceStepKind::Jump(t) => {
                    jump = true;
                    assert_eq!(*t, step.offset);
                }
                TraceStepKind::FormatBurst(_) => fmt = true,
            }
            step.apply(&mut doc);
        }
        assert!(
            ins && back && paste && split && jump && fmt,
            "kinds: ins={ins} back={back} paste={paste} split={split} jump={jump} fmt={fmt}"
        );
    }

    #[test]
    fn typing_trace_on_empty_base() {
        let trace = generate_typing_trace("", 100, 7);
        let mut doc = String::new();
        for step in &trace {
            assert!(step.offset <= doc.len());
            step.apply(&mut doc);
        }
    }

    #[test]
    fn sorted_positions_sorted_boundaries_deterministic() {
        let text = mixed_unicode(500);
        let a = generate_sorted_positions(&text, 5_000, 99);
        let b = generate_sorted_positions(&text, 5_000, 99);
        assert_eq!(a, b);
        assert_eq!(a.len(), 5_000);
        assert!(a.windows(2).all(|w| w[0] <= w[1]), "ascending");
        assert!(
            a.iter()
                .all(|&p| p <= text.len() && text.is_char_boundary(p))
        );
        let c = generate_sorted_positions(&text, 5_000, 100);
        assert_ne!(a, c);
        assert!(generate_sorted_positions(&text, 0, 1).is_empty());
        assert_eq!(generate_sorted_positions("", 3, 1), vec![0, 0, 0]);
        assert_eq!(generate_sorted_positions("ab", 4, 1).len(), 4);
        assert!(
            generate_sorted_positions("ab", 4, 1)
                .iter()
                .all(|&p| p <= 2)
        );
    }

    #[test]
    fn utf16le_bytes_exact_even_size() {
        let text = rust_lines(200);
        let bytes = utf16le_bytes(&text, 4096);
        assert_eq!(bytes.len(), 4096);
        assert_eq!(bytes[1], 0, "ASCII as UTF-16LE has zero high bytes");
        assert_eq!(utf16le_bytes("ab", 3).len(), 2, "odd target rounds down");
        assert_eq!(utf16le_bytes("ab", 100).len(), 4);
    }

    #[test]
    fn replay_fixtures_match_brief_assertions() {
        assert_eq!(REPLAY_CASES.len(), 5);
        for (size, width) in REPLAY_CASES {
            let bytes = replay_fixture_bytes(size, width);
            assert_eq!(bytes.len(), size, "{size}/{width}");
            assert_eq!(*bytes.last().unwrap(), b' ', "last byte must be a space");
            assert_eq!(replay_fixture_bytes(size, width), bytes, "deterministic");
            let text = replay_fixture(size, width);
            assert_eq!(text.len(), size);
        }
        assert_eq!(
            replay_fixture_name(10 * REPLAY_MIB, 64),
            "edit-10485760-64.js"
        );
        assert_eq!(replay_fixture_name(128 * 1024, 64), "edit-131072-64.js");
        let single = replay_fixture(10 * REPLAY_MIB, 10 * REPLAY_MIB);
        assert!(!single.contains('\n'));
        assert_eq!(replay_rows(10 * REPLAY_MIB, 10 * REPLAY_MIB), vec![0]);
        assert_eq!(replay_rows(10 * REPLAY_MIB, 64), vec![0, 81920, 163839]);
        assert_eq!(replay_rows(128 * 1024, 64), vec![0, 1024, 2047]);
    }

    #[test]
    fn replay_tab_fixtures_are_distinct_at_offset_20() {
        let mut tags = std::collections::BTreeSet::new();
        for n in 0..REPLAY_TAB_COUNT {
            let bytes = replay_tab_fixture_bytes(n, REPLAY_MIB, 64);
            assert_eq!(bytes.len(), REPLAY_MIB);
            assert_eq!(*bytes.last().unwrap(), b' ');
            let tag = String::from_utf8(bytes[20..23].to_vec()).unwrap();
            assert_eq!(tag, format!("{n:03}"));
            tags.insert(tag);
        }
        assert_eq!(tags.len(), 100);
        assert_eq!(replay_tab_name(7), "tabs/tab-007.js");
        assert_eq!(replay_tab_name(99), "tabs/tab-099.js");
    }

    #[test]
    fn sha256_matches_known_vectors() {
        assert_eq!(
            sha256_hex(b""),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
        assert_eq!(
            sha256_hex(b"abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        assert_eq!(
            sha256_hex(b"abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq"),
            "248d6a61d20638b8e5c026930c3e6039a33ce45964ff2167f6ecedd419db06c1"
        );
    }

    #[test]
    fn floor_boundary_snaps_down() {
        let text = "a\u{4f60}b"; // 1 + 3 + 1 bytes
        assert_eq!(floor_char_boundary(text, 0), 0);
        assert_eq!(floor_char_boundary(text, 2), 1);
        assert_eq!(floor_char_boundary(text, 4), 4);
        assert_eq!(floor_char_boundary(text, 999), 5);
    }
}
