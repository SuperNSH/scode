use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::hint::black_box;
use std::time::Instant;

use scode_doc::{
    DiffScratch, Rope, ShadowDoc, apply_byte_edits_to_string, apply_edits_to_string, diff_ropes,
    line_starts_for_str, utf16_len_str, utf16_to_byte_in_str,
};
use scode_proto::{ByteRange, DocId, DocumentConfig};

thread_local! {
    static ALLOC_MEASURING: Cell<bool> = const { Cell::new(false) };
    static ALLOC_COUNT: Cell<usize> = const { Cell::new(0) };
    static ALLOC_BYTES: Cell<usize> = const { Cell::new(0) };
}

struct CountingAllocator;

fn alloc_measuring() -> bool {
    ALLOC_MEASURING.try_with(|c| c.get()).unwrap_or(false)
}

fn record_counted_alloc(size: usize) {
    if alloc_measuring() {
        let _ = ALLOC_COUNT.try_with(|c| c.set(c.get() + 1));
        let _ = ALLOC_BYTES.try_with(|c| c.set(c.get() + size));
    }
}

fn counted_alloc_snapshot() -> (usize, usize) {
    (
        ALLOC_COUNT.try_with(|c| c.get()).unwrap_or(0),
        ALLOC_BYTES.try_with(|c| c.get()).unwrap_or(0),
    )
}

fn set_alloc_measuring(on: bool) {
    let _ = ALLOC_MEASURING.try_with(|c| c.set(on));
}

unsafe impl GlobalAlloc for CountingAllocator {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let ptr = unsafe { System.alloc(layout) };
        if !ptr.is_null() {
            record_counted_alloc(layout.size());
        }
        ptr
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        unsafe { System.dealloc(ptr, layout) }
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        let new_ptr = unsafe { System.realloc(ptr, layout, new_size) };
        if !new_ptr.is_null() && new_size > layout.size() {
            record_counted_alloc(new_size - layout.size());
        }
        new_ptr
    }
}

#[global_allocator]
static GLOBAL_ALLOCATOR: CountingAllocator = CountingAllocator;

fn make_text(target: usize) -> String {
    let mut text = String::with_capacity(target);
    let mut i = 0usize;
    loop {
        let line = format!("line {i:06} some reasonably ordinary content\n");
        if text.len() + line.len() > target {
            break;
        }
        text.push_str(&line);
        i += 1;
    }
    text
}

fn make_unicode_text(target: usize) -> String {
    let mut text = String::with_capacity(target);
    let mut i = 0usize;
    loop {
        let line = format!("行 {i:06} \u{1f980} some \u{4e2d}\u{6587} content\n");
        if text.len() + line.len() > target {
            break;
        }
        text.push_str(&line);
        i += 1;
    }
    text
}

fn scattered_variant(text: &str) -> String {
    let mut variant = text.to_owned();
    for fraction in [1usize, 3, 5, 7, 9] {
        let from = variant.len() * fraction / 10;
        if let Some(rel) = variant[from..].find("some") {
            let at = from + rel;
            variant.replace_range(at..at + 4, "s0me");
        }
    }
    variant
}

struct Rng(u64);

impl Rng {
    fn next_u64(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    fn below(&mut self, n: usize) -> usize {
        (self.next_u64() % n.max(1) as u64) as usize
    }
}

fn random_text(rng: &mut Rng, max_chars: usize) -> String {
    let alphabet = [
        'a',
        'Z',
        ' ',
        '\n',
        '\r',
        'é',
        'ß',
        '中',
        '文',
        '\u{1f980}',
        '𝄞',
        '\u{2028}',
        '\u{0b}',
        '"',
        '\\',
        '\u{01}',
    ];
    let n = rng.below(max_chars + 1);
    let mut s = String::new();
    for _ in 0..n {
        s.push(alphabet[rng.below(alphabet.len())]);
    }
    s
}

fn oracle_utf16_to_byte(s: &str, target: usize) -> Result<usize, String> {
    let mut units = 0usize;
    for (idx, ch) in s.char_indices() {
        if units == target {
            return Ok(idx);
        }
        units += ch.len_utf16();
        if units > target {
            return Err(format!(
                "E_PARSE:utf16 offset {target} splits a surrogate pair"
            ));
        }
    }
    if units == target {
        Ok(s.len())
    } else {
        Err(format!(
            "E_PARSE:utf16 offset {target} exceeds string utf16 length {units}"
        ))
    }
}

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

#[test]
fn observe_scattered_10mb_allocates_under_20k_bytes_per_observe() {
    let old = make_text(10 * 1024 * 1024);
    let new = scattered_variant(&old);
    assert_ne!(old, new);
    assert!(old.len() > DocumentConfig::default().diff_byte_cap);
    let mut doc = ShadowDoc::new(DocId(30), &old);
    let delta = doc.observe(&new).unwrap().expect("scattered delta");
    assert_eq!(apply_edits_to_string(&old, &delta.edits).unwrap(), new);
    let delta = doc.observe(&old).unwrap().expect("scattered delta back");
    assert_eq!(apply_edits_to_string(&new, &delta.edits).unwrap(), old);
    assert_eq!(doc.metrics.block_diffs, 2);
    let reps = 5usize;
    set_alloc_measuring(true);
    let (count0, bytes0) = counted_alloc_snapshot();
    for i in 0..reps {
        let target = if i % 2 == 0 { &new } else { &old };
        let delta = doc.observe(target).unwrap();
        black_box(delta.as_ref().map(|d| d.edits.len()));
    }
    let (count1, bytes1) = counted_alloc_snapshot();
    set_alloc_measuring(false);
    let allocs = count1.saturating_sub(count0);
    let bytes = bytes1.saturating_sub(bytes0);
    let expected_text = if reps % 2 == 1 { &new } else { &old };
    assert_eq!(doc.text(), *expected_text);
    assert_eq!(doc.rev.as_u64(), 2 + reps as u64);
    assert!(
        bytes < 20_000 * reps,
        "observe_scattered_10mb allocated {bytes} bytes over {reps} observes ({allocs} allocs): expected under 20000 bytes/op"
    );
}

#[test]
fn text_10mib_allocates_presized_bytes_per_call() {
    let old = make_text(10 * 1024 * 1024);
    let doc = ShadowDoc::new(DocId(31), &old);
    assert_eq!(doc.text(), old);
    let snap = doc.snapshot();
    assert_eq!(snap.text(), old);
    let reps = 3usize;
    set_alloc_measuring(true);
    let (count0, bytes0) = counted_alloc_snapshot();
    for _ in 0..reps {
        let text = doc.text();
        black_box(text.len());
        black_box(&text);
    }
    let (count1, bytes1) = counted_alloc_snapshot();
    set_alloc_measuring(false);
    let allocs = count1.saturating_sub(count0);
    let bytes = bytes1.saturating_sub(bytes0);
    assert!(
        bytes <= 10_500_000 * reps,
        "ShadowDoc::text() on 10 MiB allocated {bytes} bytes over {reps} calls ({allocs} allocs): expected at most 10500000 bytes/op"
    );
    set_alloc_measuring(true);
    let (count0, bytes0) = counted_alloc_snapshot();
    for _ in 0..reps {
        let text = snap.text();
        black_box(text.len());
        black_box(&text);
    }
    let (count1, bytes1) = counted_alloc_snapshot();
    set_alloc_measuring(false);
    let allocs = count1.saturating_sub(count0);
    let bytes = bytes1.saturating_sub(bytes0);
    assert!(
        bytes <= 10_500_000 * reps,
        "DocSnapshot::text() on 10 MiB allocated {bytes} bytes over {reps} calls ({allocs} allocs): expected at most 10500000 bytes/op"
    );
}

#[test]
fn slice_byte_64k_allocates_presized_bytes_per_call() {
    let text = make_text(262_144);
    let doc = ShadowDoc::new(DocId(32), &text);
    let range = ByteRange {
        start: 100_000,
        end: 164_000,
    };
    assert_eq!(doc.slice_byte(range).unwrap(), &text[100_000..164_000]);
    let reps = 20usize;
    set_alloc_measuring(true);
    let (count0, bytes0) = counted_alloc_snapshot();
    for _ in 0..reps {
        let slice = doc.slice_byte(range).unwrap();
        black_box(slice.len());
        black_box(&slice);
    }
    let (count1, bytes1) = counted_alloc_snapshot();
    set_alloc_measuring(false);
    let allocs = count1.saturating_sub(count0);
    let bytes = bytes1.saturating_sub(bytes0);
    assert!(
        bytes <= 66_000 * reps,
        "slice_byte 64 KiB allocated {bytes} bytes over {reps} calls ({allocs} allocs): expected at most 66000 bytes/op"
    );
}

#[test]
fn utf16_to_byte_in_str_differential_matches_oracle() {
    let mut rng = Rng(0x1234_5678_9abc_def0);
    let mut texts: Vec<String> = vec![
        String::new(),
        "a".to_string(),
        "x".repeat(1000),
        "héllo \u{1f980} 中文 𝄞".to_string(),
        "\u{1f980}".repeat(40),
        "中".repeat(50),
    ];
    for _ in 0..60 {
        texts.push(random_text(&mut rng, 300));
    }
    let mut cases = 0usize;
    let mut mismatches = 0usize;
    let mut first_mismatch = String::new();
    for text in &texts {
        let total = utf16_len_str(text);
        for target in 0..=(total + 2) {
            cases += 1;
            let got = utf16_to_byte_in_str(text, target)
                .map(|v| format!("OK:{v}"))
                .unwrap_or_else(|e| format!("ERR:{}:{}", e.code.as_str(), e.message));
            let want = oracle_utf16_to_byte(text, target)
                .map(|v| format!("OK:{v}"))
                .unwrap_or_else(|e| format!("ERR:{e}"));
            if got != want {
                mismatches += 1;
                if mismatches == 1 {
                    first_mismatch = format!("target={target} want={want} got={got} text={text:?}");
                }
            }
        }
    }
    assert!(
        cases >= 12_000,
        "differential ran only {cases} cases, expected at least 12000"
    );
    assert_eq!(
        mismatches, 0,
        "utf16_to_byte_in_str mismatched the naive oracle in {mismatches} of {cases} cases; first: {first_mismatch}"
    );
}

fn naive_utf16_to_byte_walk(s: &str, target: usize) -> usize {
    let mut units = 0usize;
    for (byte_idx, ch) in s.char_indices() {
        if units == target {
            return byte_idx;
        }
        units += ch.len_utf16();
    }
    s.len()
}

#[test]
fn utf16_to_byte_in_str_unicode_at_end_256k_is_fast() {
    let text = make_unicode_text(262_144);
    let total = utf16_len_str(&text);
    assert_eq!(utf16_to_byte_in_str(&text, total).unwrap(), text.len());
    assert_eq!(naive_utf16_to_byte_walk(&text, total), text.len());
    for _ in 0..20 {
        black_box(utf16_to_byte_in_str(black_box(&text), black_box(total)).unwrap());
        black_box(naive_utf16_to_byte_walk(black_box(&text), black_box(total)));
    }
    let batch = 20usize;
    let mut fast_min_us = f64::INFINITY;
    let mut naive_min_us = f64::INFINITY;
    for _ in 0..25 {
        let started = Instant::now();
        for _ in 0..batch {
            let byte = utf16_to_byte_in_str(black_box(&text), black_box(total)).unwrap();
            black_box(byte);
        }
        let avg_us = started.elapsed().as_secs_f64() * 1_000_000.0 / batch as f64;
        if avg_us < fast_min_us {
            fast_min_us = avg_us;
        }
        let started = Instant::now();
        for _ in 0..batch {
            black_box(naive_utf16_to_byte_walk(black_box(&text), black_box(total)));
        }
        let avg_us = started.elapsed().as_secs_f64() * 1_000_000.0 / batch as f64;
        if avg_us < naive_min_us {
            naive_min_us = avg_us;
        }
    }
    // why: paired ratios move ~7 points with link layout alone (same source: 55.05 %
    // without kache, 62 % kache-served, 2026-12-22); 55 % sat on the measurement.
    assert!(
        fast_min_us <= naive_min_us * 0.70,
        "utf16_to_byte_in_str unicode-at-end 256 KiB took {fast_min_us:.1} us/op vs naive per-char walk {naive_min_us:.1} us/op (min of 25 batches of {batch}): expected at most 70% of the naive walk"
    );
    if cfg!(not(debug_assertions)) {
        assert!(
            fast_min_us <= 90.0,
            "utf16_to_byte_in_str unicode-at-end 256 KiB took {fast_min_us:.1} us/op (min of 25 batches of {batch}): expected at most 90 us/op in release"
        );
    }
}

#[test]
fn cr_only_double_cr_tier2_reconstructs() {
    let old = "some content line\r\r".repeat(400);
    let mut new = old.clone();
    for rel in [10usize, 1500, 3000, 4500, 6000] {
        let at = new[rel..].find("some").map(|r| rel + r).unwrap();
        new.replace_range(at..at + 4, "s0me");
    }
    assert_eq!(line_starts_for_str(&new), naive_line_starts(&new));
    let config = DocumentConfig::default();
    let rope = Rope::from_str(&old);
    let mut scratch = DiffScratch::new();
    let result = diff_ropes(&rope, &new, &config, &mut scratch);
    assert!(result.used_imara, "expected tier 2: {result:?}");
    assert_eq!(
        apply_byte_edits_to_string(&old, &result.byte_edits).unwrap(),
        new
    );
    assert_eq!(
        apply_edits_to_string(&old, &result.utf16_edits).unwrap(),
        new
    );
    let mut doc = ShadowDoc::new(DocId(33), &old);
    let delta = doc.observe(&new).unwrap().expect("cr-only delta");
    assert_eq!(apply_edits_to_string(&old, &delta.edits).unwrap(), new);
    assert_eq!(doc.text(), new);
    assert_eq!(doc.line_starts(), naive_line_starts(&new).as_slice());
}
