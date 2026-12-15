#[path = "/home/thragg/nsh/scode/crates/scode-bench/src/alloc_tracker.rs"]
mod alloc_tracker;
mod cand;

use alloc_tracker::{CountingAllocator, snapshot};
use scode_doc::{
    BlockHashIndex, DiffScratch, Rope, ShadowDoc, apply_byte_edits_to_string,
    apply_byte_edits_to_rope, apply_edits_to_rope, diff_ropes, hash_bytes, hash_rope,
    line_starts_for_rope, line_starts_for_str, rope_equals_str, utf16_len_str,
    utf16_to_byte_in_str,
};
use scode_proto::{
    ChangeOrigin, coalesce_edits, DocDelta, DocId, DocumentConfig, EditList, Revision, TextEdit,
};
use smallvec::SmallVec;
use std::hint::black_box;
use std::time::Instant;

#[global_allocator]
static GLOBAL_ALLOCATOR: CountingAllocator = CountingAllocator;

fn pct(sorted: &[u64], p: f64) -> u64 {
    if sorted.is_empty() {
        return 0;
    }
    let rank = (p * sorted.len() as f64).ceil() as usize;
    sorted[rank.max(1).min(sorted.len()) - 1]
}

fn measure<F: FnMut()>(name: &str, per_sample: usize, samples: usize, f: &mut F) {
    for _ in 0..3 {
        for _ in 0..per_sample {
            f();
        }
    }
    let snap0 = snapshot();
    let mut times: Vec<u64> = Vec::with_capacity(samples);
    for _ in 0..samples {
        let t0 = Instant::now();
        for _ in 0..per_sample {
            f();
        }
        times.push(t0.elapsed().as_nanos() as u64 / per_sample as u64);
    }
    let snap1 = snapshot();
    let d = snap0.delta_until(snap1);
    times.sort_unstable();
    let total_calls = (per_sample * samples) as u64;
    println!(
        "RESULT {name} p50_ns={} min_ns={} p95_ns={} allocs_per_op={:.4} bytes_alloc_per_op={:.1}",
        pct(&times, 0.50),
        times.first().copied().unwrap_or(0),
        pct(&times, 0.95),
        d.alloc_count as f64 / total_calls as f64,
        d.bytes_allocated as f64 / total_calls as f64,
    );
}

fn measure_each<T, G: FnMut() -> T, F: FnMut(&mut T)>(
    name: &str,
    samples: usize,
    make_fn: &mut G,
    f: &mut F,
) {
    for _ in 0..3 {
        let mut v = make_fn();
        f(&mut v);
    }
    let snap0 = snapshot();
    let mut times: Vec<u64> = Vec::with_capacity(samples);
    for _ in 0..samples {
        let mut v = make_fn();
        let t0 = Instant::now();
        f(&mut v);
        times.push(t0.elapsed().as_nanos() as u64);
        black_box(&v);
    }
    let snap1 = snapshot();
    let d = snap0.delta_until(snap1);
    times.sort_unstable();
    println!(
        "RESULT {name} p50_ns={} min_ns={} p95_ns={} allocs_per_op={:.4} bytes_alloc_per_op={:.1}",
        pct(&times, 0.50),
        times.first().copied().unwrap_or(0),
        pct(&times, 0.95),
        d.alloc_count as f64 / samples as f64,
        d.bytes_allocated as f64 / samples as f64,
    );
}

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

fn single_char_variant(text: &str) -> String {
    let mut variant = text.to_owned();
    let mut at = variant.len() / 2;
    while at > 0 && !variant.is_char_boundary(at) {
        at -= 1;
    }
    let ch = variant[at..].chars().next().expect("non-empty half");
    let replacement = if ch == 'Z' { "Y" } else { "Z" };
    variant.replace_range(at..at + ch.len_utf8(), replacement);
    variant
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
    let alphabet = ['a', 'Z', ' ', '\n', '\r', 'é', 'ß', '中', '文', '\u{1f980}', '𝄞', '\u{2028}', '\u{0b}', '"', '\\', '\u{01}'];
    let n = rng.below(max_chars + 1);
    let mut s = String::new();
    for _ in 0..n {
        s.push(alphabet[rng.below(alphabet.len())]);
    }
    s
}

fn check_utf16_cand() {
    let mut rng = Rng(0x1234_5678_9abc_def0);
    let mut cases = 0usize;
    let mut mismatches = 0usize;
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
    for text in &texts {
        let total = utf16_len_str(text);
        for target in 0..=(total + 2) {
            cases += 1;
            let base = utf16_to_byte_in_str(text, target)
                .map_err(|e| format!("{}:{}", e.code.as_str(), e.message));
            let cand = cand::utf16_to_byte_cand(text, target)
                .map_err(|e| format!("E_PARSE:{}", e));
            let base_norm = match &base {
                Ok(v) => format!("OK:{v}"),
                Err(m) => format!("ERR:{m}"),
            };
            let cand_norm = match &cand {
                Ok(v) => format!("OK:{v}"),
                Err(m) => format!("ERR:{m}"),
            };
            if base_norm != cand_norm {
                mismatches += 1;
                if mismatches <= 3 {
                    println!("CHECK utf16_cand mismatch target={target} base={base_norm} cand={cand_norm}");
                }
            }
        }
    }
    println!("CHECK utf16_to_byte_cand cases={cases} mismatches={mismatches}");
}

fn check_proto_utf16_cand() {
    let mut rng = Rng(0x0fed_cba9_8765_4321);
    let mut mismatches = 0usize;
    let mut cases = 0usize;
    let fixtures = [
        "hello \u{4e16}\u{754c} \u{1f980} scode".to_string(),
        "a".repeat(4096),
        "中".repeat(1365),
        "\u{1f980}".repeat(1024),
        "é".repeat(31),
        "é".repeat(32),
        "é".repeat(33),
        "\u{1f980}".repeat(9),
    ];
    let mut all: Vec<String> = fixtures.to_vec();
    for _ in 0..200 {
        all.push(random_text(&mut rng, 500));
    }
    for text in &all {
        cases += 1;
        let base = TextEdit::insert(0, text.as_str()).new_len_utf16();
        let cand = cand::utf16_len_u32_cand(text);
        if base != cand {
            mismatches += 1;
            println!("CHECK proto_utf16 mismatch base={base} cand={cand} len={}", text.len());
        }
    }
    println!("CHECK proto_utf16_cand cases={cases} mismatches={mismatches}");
}

fn check_split_cand() {
    let texts = [
        make_text(262_144),
        "a\r\nb\rc\n\r\rd\n".repeat(100),
        "no breaks at all".to_string(),
        "\r".to_string(),
        "\r\n".to_string(),
        String::new(),
        "trailing cr\r".to_string(),
    ];
    let mut mismatches = 0usize;
    for text in &texts {
        let a = cand::split_hash_iter(text.as_bytes());
        let b = cand::split_hash_oneshot(text.as_bytes());
        if a != b {
            mismatches += 1;
            println!("CHECK split mismatch iter={a:?} oneshot={b:?}");
        }
    }
    println!("CHECK split_hash mismatches={mismatches}");
}

fn check_hand_json() {
    let mk = |edits: Vec<TextEdit>| {
        DocDelta::new(
            DocId(7),
            Revision::new(3),
            Revision::new(4),
            ChangeOrigin::Programmatic,
            edits.into_iter().collect(),
            12345,
        )
    };
    let deltas = vec![
        mk(vec![TextEdit::replace(1, 4, "hello").unwrap()]),
        mk(vec![TextEdit::insert(0, "héllo \u{1f980} 中文")]),
        mk(vec![
            TextEdit::replace(0, 3, "a\"b\\c\nd\te\u{01}f\u{08}g\u{0c}h").unwrap(),
            TextEdit::insert(9, ""),
            TextEdit::delete(20, 25).unwrap(),
        ]),
        DocDelta::default(),
    ];
    let mut mismatches = 0usize;
    for d in &deltas {
        let want = serde_json::to_string(d).unwrap();
        let got = cand::hand_json_doc_delta(d);
        if want != got {
            mismatches += 1;
            println!("CHECK hand_json mismatch want={want} got={got}");
        }
    }
    println!("CHECK hand_json_doc_delta mismatches={mismatches}");
}

fn main() {
    let loadavg = std::fs::read_to_string("/proc/loadavg").unwrap_or_default();
    println!("LOADAVG_BEFORE {}", loadavg.trim());
    println!(
        "SIZES TextEdit={} ByteEdit={} DocDelta={} EditList={} SmallVec4TextEdit={}",
        std::mem::size_of::<TextEdit>(),
        std::mem::size_of::<scode_proto::ByteEdit>(),
        std::mem::size_of::<DocDelta>(),
        std::mem::size_of::<EditList>(),
        std::mem::size_of::<SmallVec<[TextEdit; 4]>>(),
    );
    check_utf16_cand();
    check_proto_utf16_cand();
    check_split_cand();
    check_hand_json();

    let text_256k = make_text(262_144);
    let text_1m = make_text(1_048_576);
    let text_10m = make_text(10 * 1024 * 1024);
    let uni_256k = make_unicode_text(262_144);
    let config = DocumentConfig::default();

    {
        let mut dst = vec![0u8; text_10m.len()];
        let src = text_10m.as_bytes();
        let mut f = || {
            dst.copy_from_slice(src);
            black_box(&dst);
        };
        measure("oracle_memcpy_10mb", 1, 30, &mut f);
    }
    {
        let bytes = text_10m.as_bytes();
        let mut f = || {
            let mut count = 0usize;
            let mut rest = bytes;
            while let Some(i) = memchr::memchr2(b'\n', b'\r', rest) {
                count += 1;
                rest = &rest[i + 1..];
            }
            black_box(count);
        };
        measure("oracle_memchr2_oneshot_count_10mb", 1, 30, &mut f);
    }
    {
        let bytes = text_10m.as_bytes();
        let mut f = || {
            let count = memchr::memchr2_iter(b'\n', b'\r', bytes).count();
            black_box(count);
        };
        measure("oracle_memchr2_iter_count_10mb", 1, 30, &mut f);
    }
    {
        let a = text_10m.as_bytes();
        let b = text_10m.clone().into_bytes();
        let mut f = || {
            black_box(a == b.as_slice());
        };
        measure("oracle_memcmp_full_eq_10mb", 1, 30, &mut f);
    }
    {
        let bytes = text_10m.as_bytes();
        let mut f = || {
            black_box(hash_bytes(black_box(bytes)));
        };
        measure("hash_bytes_10mb", 1, 30, &mut f);
    }
    {
        let rope = Rope::from_str(&text_10m);
        let mut f = || {
            black_box(hash_rope(black_box(&rope)));
        };
        measure("hash_rope_10mb", 1, 30, &mut f);
    }
    {
        let rope = Rope::from_str(&text_10m);
        let mut f = || {
            let starts = line_starts_for_rope(&rope);
            black_box(starts.len());
            black_box(&starts);
        };
        measure("line_starts_for_rope_10mb", 1, 30, &mut f);
    }
    {
        let mut f = || {
            let starts = line_starts_for_str(&text_10m);
            black_box(starts.len());
            black_box(&starts);
        };
        measure("line_starts_for_str_10mb", 1, 30, &mut f);
    }
    {
        let rope = Rope::from_str(&text_10m);
        let mut f = || {
            black_box(rope_equals_str(&rope, &text_10m));
        };
        measure("rope_equals_str_10mb", 1, 30, &mut f);
    }
    {
        let mut f = || {
            let idx = BlockHashIndex::build_str(&text_10m, 16 * 1024);
            black_box(idx.blocks().len());
            black_box(&idx);
        };
        measure("blockhash_build_str_10mb_16k", 1, 20, &mut f);
    }
    {
        let bytes = text_10m.as_bytes();
        let mut f = || {
            black_box(cand::exotic_iter_replica(black_box(bytes)));
        };
        measure("exotic_count_iter_replica_10mb", 1, 30, &mut f);
    }
    {
        let mut f = || {
            black_box(scode_doc::count_exotic_breaks_str(black_box(&text_10m)));
        };
        measure("exotic_count_public_oneshot_10mb", 1, 30, &mut f);
    }

    for (label, text) in [("256k", &text_256k), ("1m", &text_1m), ("10mb", &text_10m)] {
        let text_b = scattered_variant(text);
        let rope_a = Rope::from_str(text);
        let rope_b = Rope::from_str(&text_b);
        let mut scratch = DiffScratch::new();
        let check = diff_ropes(&rope_a, &text_b, &config, &mut scratch);
        let rebuilt = apply_byte_edits_to_string(text, &check.byte_edits).unwrap();
        println!("CHECK diff_{label}_reconstruct {}", rebuilt == text_b);
        let mut forward = true;
        let name = format!("diff_scattered_{label}");
        let mut f = || {
            let result = if forward {
                diff_ropes(&rope_a, &text_b, &config, &mut scratch)
            } else {
                diff_ropes(&rope_b, text, &config, &mut scratch)
            };
            forward = !forward;
            black_box(result.byte_edits.len());
            black_box(&result);
        };
        measure(&name, 1, 30, &mut f);
    }

    for (label, text) in [("256k", &text_256k), ("10mb", &text_10m)] {
        let text_b = single_char_variant(text);
        let mut doc = ShadowDoc::new(DocId(11), text);
        let mut show_b = true;
        let name = format!("observe_single_{label}");
        let mut f = || {
            let target = if show_b { &text_b } else { text };
            show_b = !show_b;
            black_box(doc.observe(target).unwrap().map(|d| d.edits.len()));
        };
        measure(&name, 1, 30, &mut f);
    }

    for (label, text) in [("256k", &text_256k), ("10mb", &text_10m)] {
        let text_b = scattered_variant(text);
        let mut doc = ShadowDoc::new(DocId(12), text);
        let mut show_b = true;
        let name = format!("observe_scattered_{label}");
        let mut f = || {
            let target = if show_b { &text_b } else { text };
            show_b = !show_b;
            black_box(doc.observe(target).unwrap().map(|d| d.edits.len()));
        };
        measure(&name, 1, 30, &mut f);
    }

    for (label, text) in [("256k", &text_256k), ("10mb", &text_10m)] {
        let text_b = scattered_variant(text);
        let mut rope = Rope::from_str(text);
        let mut scratch = DiffScratch::new();
        let mut show_b = true;
        let name = format!("manual_diff_apply_noprescan_{label}");
        let mut f = || {
            let target: &str = if show_b { &text_b } else { text };
            show_b = !show_b;
            let result = diff_ropes(&rope, target, &config, &mut scratch);
            apply_byte_edits_to_rope(&mut rope, &result.byte_edits).unwrap();
            black_box(result.byte_edits.len());
        };
        measure(&name, 1, 30, &mut f);
    }

    {
        let text_b = single_char_variant(&text_256k);
        let mut at_byte = text_256k.len() / 2;
        while at_byte > 0 && !text_256k.is_char_boundary(at_byte) {
            at_byte -= 1;
        }
        let mut text_ins = text_256k.clone();
        text_ins.insert(at_byte, 'Z');
        let mut doc = ShadowDoc::new(DocId(13), &text_256k);
        let at_utf16 = doc.byte_to_utf16(at_byte as u32).unwrap();
        let mut show_b = true;
        let _ = &text_b;
        let mut f = || {
            if show_b {
                black_box(doc.apply_local(&[TextEdit::insert(at_utf16, "Z")]).unwrap().edits.len());
                black_box(doc.observe(&text_ins).unwrap().map(|d| d.edits.len()));
            } else {
                let delete = TextEdit::replace(at_utf16, at_utf16 + 1, "").unwrap();
                black_box(doc.apply_local(&[delete]).unwrap().edits.len());
                black_box(doc.observe(&text_256k).unwrap().map(|d| d.edits.len()));
            }
            show_b = !show_b;
        };
        measure("apply_local_echo_256k", 1, 50, &mut f);
    }

    {
        let rope0 = Rope::from_str(&uni_256k);
        let mid = (uni_256k.len() / 2) as u32;
        let mut f = || {
            let mut rope = rope0.clone();
            let edit = TextEdit::insert(mid, "Z");
            apply_edits_to_rope(&mut rope, std::slice::from_ref(&edit)).unwrap();
            black_box(rope.len_bytes());
        };
        measure("apply_edits_rope_single_unicode_256k", 200, 30, &mut f);
    }
    {
        let rope0 = Rope::from_str(&text_10m);
        let mid = (text_10m.len() / 2) as u32;
        let mut f = || {
            let mut rope = rope0.clone();
            let edit = TextEdit::insert(mid, "Z");
            apply_edits_to_rope(&mut rope, std::slice::from_ref(&edit)).unwrap();
            black_box(rope.len_bytes());
        };
        measure("apply_edits_rope_single_ascii_10mb", 200, 30, &mut f);
    }
    {
        let rope0 = Rope::from_str(&uni_256k);
        let mid_chars = rope0.len_chars() / 2;
        let mut f = || {
            let mut rope = rope0.clone();
            rope.try_insert(mid_chars, "Z").unwrap();
            black_box(rope.len_bytes());
        };
        measure("oracle_rope_try_insert_raw_unicode_256k", 200, 30, &mut f);
    }

    {
        let doc = ShadowDoc::new(DocId(14), &text_256k);
        let starts = doc.line_starts().to_vec();
        let step = (starts.len() / 5000).max(1);
        let offsets: Vec<u32> = starts.iter().step_by(step).take(5000).copied().collect();
        let mut out: Vec<scode_proto::LineCol> = Vec::with_capacity(offsets.len());
        let mut f = || {
            doc.batch_byte_to_line_col(&offsets, &mut out).unwrap();
            black_box(out.len());
            black_box(&out);
        };
        measure("coords_batch_5k_ascii_256k", 1, 50, &mut f);
    }
    {
        let doc = ShadowDoc::new(DocId(15), &uni_256k);
        let starts = doc.line_starts().to_vec();
        let step = (starts.len() / 5000).max(1);
        let offsets: Vec<u32> = starts.iter().step_by(step).take(5000).copied().collect();
        let mut out: Vec<scode_proto::LineCol> = Vec::with_capacity(offsets.len());
        let mut f = || {
            doc.batch_byte_to_line_col(&offsets, &mut out).unwrap();
            black_box(out.len());
            black_box(&out);
        };
        measure("coords_batch_5k_unicode_256k", 1, 50, &mut f);
    }
    {
        let doc = ShadowDoc::new(DocId(16), &uni_256k);
        let mid = (uni_256k.len() / 2) as u32;
        let units = doc.byte_to_utf16(mid).unwrap();
        let mut f = || {
            black_box(doc.byte_to_utf16(black_box(mid)).unwrap());
        };
        measure("coords_byte_to_utf16_unicode_warm", 1000, 30, &mut f);
        let mut g = || {
            black_box(doc.utf16_to_byte(black_box(units)).unwrap());
        };
        measure("coords_utf16_to_byte_unicode_warm", 1000, 30, &mut g);
        let mut h = || {
            black_box(doc.byte_to_line_col(black_box(mid)).unwrap());
        };
        measure("coords_byte_to_line_col_unicode_warm", 1000, 30, &mut h);
    }
    {
        let mut f = || {
            let doc = ShadowDoc::new(DocId(17), &uni_256k);
            black_box(doc.len_bytes());
            black_box(&doc);
        };
        measure("shadowdoc_new_unicode_256k", 50, 30, &mut f);
    }
    {
        let doc = ShadowDoc::new(DocId(18), &text_10m);
        let mut f = || {
            black_box(doc.snapshot());
        };
        measure("snapshot_10mb", 1000, 30, &mut f);
        let mut g = || {
            let t = doc.text();
            black_box(t.len());
            black_box(&t);
        };
        measure("doc_text_copy_10mb", 1, 30, &mut g);
        let rope10 = Rope::from_str(&text_10m);
        let mut h = || {
            let t = cand::rope_text_presized(&rope10);
            black_box(t.len());
            black_box(&t);
        };
        measure("doc_text_presized_cand_10mb", 1, 30, &mut h);
        println!("CHECK text_presized_equal {}", doc.text() == cand::rope_text_presized(&rope10));
    }
    {
        let doc = ShadowDoc::new(DocId(19), &text_256k);
        let nlines = doc.len_lines() as u32;
        let mut f = || {
            let mut total = 0usize;
            for line in 0..nlines {
                total += doc.line_text(line).unwrap().len();
            }
            black_box(total);
        };
        measure("line_text_all_lines_256k", 1, 30, &mut f);
        let rope = Rope::from_str(&text_256k);
        let mut g = || {
            let mut total = 0usize;
            for chunk in rope.chunks() {
                total += chunk.len();
            }
            black_box(total);
        };
        measure("oracle_chunks_iter_256k", 1, 30, &mut g);
        let rope256 = Rope::from_str(&text_256k);
        let mut mismatches = 0usize;
        for line in 0..nlines {
            if doc.line_text(line).unwrap() != cand::line_text_cand(&rope256, line).unwrap() {
                mismatches += 1;
            }
        }
        println!("CHECK line_text_cand mismatches={mismatches}");
        let mut h = || {
            let mut total = 0usize;
            for line in 0..nlines {
                total += cand::line_text_cand(&rope256, line).unwrap().len();
            }
            black_box(total);
        };
        measure("line_text_all_cand_256k", 1, 30, &mut h);
        let range = scode_proto::ByteRange { start: 100_000, end: 164_000 };
        let mut i = || {
            black_box(doc.slice_byte(range).unwrap().len());
        };
        measure("slice_byte_64k_256k_baseline", 200, 30, &mut i);
        let mut j = || {
            black_box(cand::slice_range_presized(&rope256, 100_000, 164_000).len());
        };
        measure("slice_byte_64k_256k_cand", 200, 30, &mut j);
        println!("CHECK slice_cand_equal {}", doc.slice_byte(range).unwrap() == cand::slice_range_presized(&rope256, 100_000, 164_000));
    }

    {
        let text_b10 = scattered_variant(&text_10m);
        let lo = 1024 * 1024;
        let hi = text_10m.len() - 1024 * 1024;
        let mid_a = &text_10m.as_bytes()[lo..hi];
        let mid_b = &text_b10.as_bytes()[lo..hi];
        let mut f = || {
            black_box(hash_bytes(black_box(mid_a)) ^ hash_bytes(black_box(mid_b)));
        };
        measure("hash_bytes_both_middles_8mib_x2", 1, 30, &mut f);
        let mut g = || {
            black_box(cand::cdc_fold_rate(black_box(mid_a)) ^ cand::cdc_fold_rate(black_box(mid_b)));
        };
        measure("cdc_fold_rate_both_middles_8mib_x2", 1, 30, &mut g);
    }
    {
        let bytes = text_256k.as_bytes();
        let mut f = || {
            black_box(cand::split_hash_iter(black_box(bytes)));
        };
        measure("tier2_split_hash_iter_256k", 1, 50, &mut f);
        let mut g = || {
            black_box(cand::split_hash_oneshot(black_box(bytes)));
        };
        measure("tier2_split_hash_oneshot_256k", 1, 50, &mut g);
        let mut gl = || {
            black_box(cand::split_hash_oneshot_lanes(black_box(bytes)));
        };
        measure("tier2_split_hash_oneshot_lanes_256k", 1, 50, &mut gl);
        let rope_count = Rope::from_str(&text_256k);
        println!("CHECK rope_chunks_256k {}", rope_count.chunks().count());
        let rope_count10 = Rope::from_str(&text_10m);
        println!("CHECK rope_chunks_10mb {}", rope_count10.chunks().count());
    }

    {
        let mut rng = Rng(0x5555_aaaa_1234_9876);
        let keys_old: Vec<(u64, u32)> = (0..1200)
            .map(|_| (rng.next_u64(), 8000 + rng.below(4000) as u32))
            .collect();
        let mut keys_new = keys_old.clone();
        for i in [0usize, 300, 600, 900, 1199] {
            keys_new[i] = (rng.next_u64(), 9000);
        }
        let mut map_default: std::collections::HashMap<(u64, u32), u32> =
            std::collections::HashMap::new();
        let mut tokens: Vec<u32> = Vec::with_capacity(2400);
        let mut f = || {
            map_default.clear();
            tokens.clear();
            for key in keys_old.iter().chain(keys_new.iter()) {
                let next_id = map_default.len() as u32;
                let token = *map_default.entry(*key).or_insert(next_id);
                tokens.push(token);
            }
            black_box(tokens.len());
            black_box(&map_default);
        };
        measure("tier3_intern_default_siphash_2400", 1, 50, &mut f);
        let mut map_fx: std::collections::HashMap<(u64, u32), u32, cand::FxBuildDefault> =
            std::collections::HashMap::with_hasher(cand::FxBuildDefault);
        let mut g = || {
            map_fx.clear();
            tokens.clear();
            for key in keys_old.iter().chain(keys_new.iter()) {
                let next_id = map_fx.len() as u32;
                let token = *map_fx.entry(*key).or_insert(next_id);
                tokens.push(token);
            }
            black_box(tokens.len());
            black_box(&map_fx);
        };
        measure("tier3_intern_fx_replica_2400", 1, 50, &mut g);
        let mut same = true;
        {
            let mut md: std::collections::HashMap<(u64, u32), u32> = std::collections::HashMap::new();
            let mut mf: std::collections::HashMap<(u64, u32), u32, cand::FxBuildDefault> =
                std::collections::HashMap::with_hasher(cand::FxBuildDefault);
            let mut td: Vec<u32> = Vec::new();
            let mut tf: Vec<u32> = Vec::new();
            for key in keys_old.iter().chain(keys_new.iter()) {
                let nd = md.len() as u32;
                td.push(*md.entry(*key).or_insert(nd));
                let nf = mf.len() as u32;
                tf.push(*mf.entry(*key).or_insert(nf));
            }
            same = td == tf;
        }
        println!("CHECK tier3_intern_tokens_equal {same}");
    }
    {
        let total_u = utf16_len_str(&uni_256k);
        let mut f = || {
            black_box(utf16_to_byte_in_str(black_box(&uni_256k), black_box(total_u)).unwrap());
        };
        measure("utf16_to_byte_in_str_unicode_at_end_256k", 200, 30, &mut f);
        let mut g = || {
            black_box(cand::utf16_to_byte_cand(black_box(&uni_256k), black_box(total_u)).unwrap());
        };
        measure("utf16_to_byte_cand_unicode_at_end_256k", 200, 30, &mut g);
        let target_a = text_256k.len() - 1;
        let mut h = || {
            black_box(utf16_to_byte_in_str(black_box(&text_256k), black_box(target_a)).unwrap());
        };
        measure("utf16_to_byte_in_str_ascii_near_end_256k", 200, 30, &mut h);
        let mut i = || {
            black_box(cand::utf16_to_byte_cand(black_box(&text_256k), black_box(target_a)).unwrap());
        };
        measure("utf16_to_byte_cand_ascii_near_end_256k", 200, 30, &mut i);
    }

    {
        let ascii4k = TextEdit::insert(0, "a".repeat(4096).as_str());
        let mut f = || {
            black_box(black_box(&ascii4k).new_len_utf16());
        };
        measure("proto_new_len_utf16_ascii_4k", 2000, 30, &mut f);
        let cjk4k = TextEdit::insert(0, "中".repeat(1365).as_str());
        let mut g = || {
            black_box(cand::utf16_len_u32_cand(black_box(&cjk4k.new_text)));
        };
        measure("proto_utf16_cand_cjk_4k", 2000, 30, &mut g);
        let mut h = || {
            black_box(black_box(&cjk4k).new_len_utf16());
        };
        measure("proto_new_len_utf16_cjk_4k", 2000, 30, &mut h);
        let emoji4k = TextEdit::insert(0, "\u{1f980}".repeat(1024).as_str());
        let mut i = || {
            black_box(black_box(&emoji4k).new_len_utf16());
        };
        measure("proto_new_len_utf16_emoji_4k", 2000, 30, &mut i);
        let mut j = || {
            black_box(cand::utf16_len_u32_cand(black_box(&emoji4k.new_text)));
        };
        measure("proto_utf16_cand_emoji_4k", 2000, 30, &mut j);
        let mixed = TextEdit::insert(0, "hello \u{4e16}\u{754c} \u{1f980} scode");
        let mut k = || {
            black_box(black_box(&mixed).new_len_utf16());
        };
        measure("proto_new_len_utf16_mixed_23b", 5000, 30, &mut k);
    }

    {
        let edits1: EditList = [TextEdit::insert(10, "x")].into_iter().collect();
        let delta1 = DocDelta::new(DocId(1), Revision::ZERO, Revision::ZERO.next(), ChangeOrigin::UserTyping, edits1, 100);
        let mut f = || {
            black_box(black_box(&delta1).validate_edits().is_ok());
        };
        measure("proto_validate_edits_1edit", 5000, 30, &mut f);
        let edits4: EditList = [
            TextEdit::replace(0, 3, "aa").unwrap(),
            TextEdit::insert(10, "bbbb"),
            TextEdit::delete(20, 25).unwrap(),
            TextEdit::insert(30, "\u{1f980}"),
        ]
        .into_iter()
        .collect();
        let delta4 = DocDelta::new(DocId(1), Revision::ZERO, Revision::ZERO.next(), ChangeOrigin::UserTyping, edits4, 100);
        let mut g = || {
            black_box(black_box(&delta4).validate_edits().is_ok());
        };
        measure("proto_validate_edits_4edit", 5000, 30, &mut g);
        let mut h = || {
            black_box(black_box(&delta1).clone().edits.len());
        };
        measure("proto_docdelta_clone_1edit", 5000, 30, &mut h);
    }

    {
        let mut gen2 = || -> EditList { (0..2).map(|_| TextEdit::insert(5, "x")).collect() };
        let mut f2 = |e: &mut EditList| {
            coalesce_edits(black_box(e));
            black_box(e.len());
        };
        measure_each("proto_coalesce_adjacent_k2", 50, &mut gen2, &mut f2);
        let mut gen10 = || -> EditList { (0..10).map(|_| TextEdit::insert(5, "x")).collect() };
        let mut f10 = |e: &mut EditList| {
            coalesce_edits(black_box(e));
            black_box(e.len());
        };
        measure_each("proto_coalesce_adjacent_k10", 50, &mut gen10, &mut f10);
        let mut gen100 = || -> EditList { (0..100).map(|_| TextEdit::insert(5, "x")).collect() };
        let mut f100 = |e: &mut EditList| {
            coalesce_edits(black_box(e));
            black_box(e.len());
        };
        measure_each("proto_coalesce_adjacent_k100", 50, &mut gen100, &mut f100);
        let mut gendis = || -> EditList { (0..100).map(|i| TextEdit::insert(i * 10, "x")).collect() };
        let mut fdis = |e: &mut EditList| {
            coalesce_edits(black_box(e));
            black_box(e.len());
        };
        measure_each("proto_coalesce_disjoint_k100", 50, &mut gendis, &mut fdis);
    }

    {
        let delta1 = DocDelta::new(
            DocId(1),
            Revision::ZERO,
            Revision::ZERO.next(),
            ChangeOrigin::UserTyping,
            [TextEdit::replace(1, 4, "hello").unwrap()].into_iter().collect(),
            100,
        );
        let json = serde_json::to_string(&delta1).unwrap();
        let mut f = || {
            let s = serde_json::to_string(black_box(&delta1)).unwrap();
            black_box(s.len());
            black_box(&s);
        };
        measure("proto_serde_ser_only_1edit", 2000, 30, &mut f);
        let mut g = || {
            let back: DocDelta = serde_json::from_str(black_box(&json)).unwrap();
            black_box(back.edits.len());
            black_box(&back);
        };
        measure("proto_serde_parse_only_1edit", 2000, 30, &mut g);
        let mut h = || {
            let s = cand::hand_json_doc_delta(black_box(&delta1));
            black_box(s.len());
            black_box(&s);
        };
        measure("proto_hand_ser_only_1edit", 2000, 30, &mut h);
        let delta4 = DocDelta::new(
            DocId(1),
            Revision::ZERO,
            Revision::ZERO.next(),
            ChangeOrigin::Programmatic,
            [
                TextEdit::replace(0, 3, "aa").unwrap(),
                TextEdit::insert(10, "bbbb"),
                TextEdit::delete(20, 25).unwrap(),
                TextEdit::insert(30, "\u{1f980} 中文"),
            ]
            .into_iter()
            .collect(),
            100,
        );
        println!("CHECK hand_json_4edit_string_equal {}", serde_json::to_string(&delta4).unwrap() == cand::hand_json_doc_delta(&delta4));
        let mut i = || {
            let s = serde_json::to_string(black_box(&delta4)).unwrap();
            black_box(s.len());
            black_box(&s);
        };
        measure("proto_serde_ser_only_4edit", 2000, 30, &mut i);
        let mut j = || {
            let s = cand::hand_json_doc_delta(black_box(&delta4));
            black_box(s.len());
            black_box(&s);
        };
        measure("proto_hand_ser_only_4edit", 2000, 30, &mut j);
    }

    {
        let pool: Vec<TextEdit> = (0..8).map(|i| TextEdit::insert(i * 10, "x")).collect();
        for k in [1usize, 2, 3, 4, 8] {
            let items: Vec<TextEdit> = pool[..k].to_vec();
            let name = format!("proto_editlist_collect_k{k}");
            let mut f = || {
                let list: EditList = items.iter().cloned().collect();
                black_box(list.len());
                black_box(&list);
            };
            measure(&name, 2000, 30, &mut f);
        }
        let items3: Vec<TextEdit> = pool[..3].to_vec();
        let mut f = || {
            let list: SmallVec<[TextEdit; 4]> = items3.iter().cloned().collect();
            black_box(list.len());
            black_box(&list);
        };
        measure("proto_smallvec4_collect_k3", 2000, 30, &mut f);
        let mut g = || {
            let delta = DocDelta::new(
                DocId(1),
                Revision::ZERO,
                Revision::ZERO.next(),
                ChangeOrigin::UserTyping,
                items3.iter().cloned().collect::<EditList>(),
                100,
            );
            black_box(delta.clone().edits.len());
        };
        measure("proto_docdelta_build_clone_k3", 2000, 30, &mut g);
    }

    let loadavg_after = std::fs::read_to_string("/proc/loadavg").unwrap_or_default();
    println!("LOADAVG_AFTER {}", loadavg_after.trim());
    println!("DONE");
}