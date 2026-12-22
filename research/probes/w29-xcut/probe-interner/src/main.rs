//! Scratch copy of scode-doc's `intern_cdc_chunks` (crates/scode-doc/src/diff.rs:1642-1654)
//! with three hasher choices, measured on CDC-shaped inputs. The tier-3 diff
//! interns every chunk of both sides into a `HashMap<(u64, u32), Token>` with
//! the default SipHash-1-3 hasher; keys are already a 64-bit gear hash plus a
//! length in [2048, 65536] (CDC_MIN_BYTES..CDC_MAX_BYTES, diff.rs:152-154).

use scode_doc::{DiffScratch, Rope, diff_ropes};
use scode_proto::DocumentConfig;
use std::collections::HashMap;
use std::hash::{BuildHasherDefault, Hasher};
use std::hint::black_box;
use std::time::Instant;

struct SplitMix64(u64);
impl SplitMix64 {
    fn next_u64(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }
}

#[derive(Clone, Copy)]
struct Chunk {
    hash: u64,
    len: u32,
}

/// Two-integer hasher: multiply-xor on the already-uniform gear hash and the
/// length; no dependency, ~10 lines, the same family as scode-doc's own
/// `FastHasher64` (crates/scode-doc/src/hash.rs).
#[derive(Default)]
struct MulXor(u64);
const K: u64 = 0x9E37_79B9_7F4A_7C15;
impl Hasher for MulXor {
    fn finish(&self) -> u64 {
        self.0
    }
    fn write(&mut self, bytes: &[u8]) {
        for &b in bytes {
            self.0 = (self.0 ^ b as u64).wrapping_mul(K);
        }
    }
    fn write_u64(&mut self, v: u64) {
        self.0 = (self.0 ^ v).wrapping_mul(K);
    }
    fn write_u32(&mut self, v: u32) {
        self.0 = (self.0 ^ v as u64).wrapping_mul(K);
    }
    fn write_usize(&mut self, v: usize) {
        self.write_u64(v as u64);
    }
}

type FxMap = rustc_hash::FxHashMap<(u64, u32), u32>;
type MxMap = HashMap<(u64, u32), u32, BuildHasherDefault<MulXor>>;

fn intern_std(chunks: &[Chunk], interner: &mut HashMap<(u64, u32), u32>, tokens: &mut Vec<u32>) {
    tokens.clear();
    for chunk in chunks {
        let key = (chunk.hash, chunk.len);
        let next_id = interner.len() as u32;
        let token = *interner.entry(key).or_insert(next_id);
        tokens.push(token);
    }
}

fn intern_fx(chunks: &[Chunk], interner: &mut FxMap, tokens: &mut Vec<u32>) {
    tokens.clear();
    for chunk in chunks {
        let key = (chunk.hash, chunk.len);
        let next_id = interner.len() as u32;
        let token = *interner.entry(key).or_insert(next_id);
        tokens.push(token);
    }
}

fn intern_mx(chunks: &[Chunk], interner: &mut MxMap, tokens: &mut Vec<u32>) {
    tokens.clear();
    for chunk in chunks {
        let key = (chunk.hash, chunk.len);
        let next_id = interner.len() as u32;
        let token = *interner.entry(key).or_insert(next_id);
        tokens.push(token);
    }
}

fn make_chunks(n: usize, rng: &mut SplitMix64) -> Vec<Chunk> {
    (0..n)
        .map(|_| Chunk {
            hash: rng.next_u64(),
            len: 2048 + (rng.next_u64() % ((65_536 - 2048) / 8)) as u32 * 8,
        })
        .collect()
}

fn time_ns(mut op: impl FnMut()) -> u64 {
    let t = Instant::now();
    op();
    t.elapsed().as_nanos() as u64
}

fn bench(name: &str, chunks: &[Chunk], mut op: impl FnMut(&[Chunk], &mut Vec<u32>)) {
    let mut tokens = Vec::with_capacity(chunks.len());
    for _ in 0..3 {
        op(chunks, &mut tokens);
    }
    let mut samples = Vec::with_capacity(30);
    for _ in 0..30 {
        let mut acc = 0u64;
        let ns = time_ns(|| {
            for _ in 0..20 {
                op(chunks, &mut tokens);
                acc += tokens.iter().map(|&t| t as u64).sum::<u64>();
            }
        });
        black_box(acc);
        samples.push(ns / 20);
    }
    samples.sort_unstable();
    let p50 = samples[15] as f64 / 1e6;
    let min = samples[0] as f64 / 1e6;
    println!(
        "{name:<26} chunks={:<5} p50={:.4} ms  min={:.4} ms  {:>6.1} ns/chunk",
        chunks.len(),
        p50,
        min,
        samples[15] as f64 / chunks.len() as f64
    );
}

fn sized_code(target: usize) -> String {
    let mut s = String::with_capacity(target + 64);
    let mut i = 0usize;
    while s.len() < target {
        s.push_str(&format!("fn line_{i}() -> u32 {{ let value = {i} % 7; value * 3 + 1 }} // filler text to reach the target size\n"));
        i += 1;
    }
    s.truncate(target);
    s
}

fn scattered(base: &str) -> String {
    let mut out = base.to_owned();
    for idx in 0..5usize {
        let pos = base.len() * (idx + 1) / 6;
        let ch = out[pos..].chars().next().unwrap();
        let replacement = if ch == 'Z' || ch == '\n' { 'Y' } else { 'Z' };
        out.replace_range(pos..pos + ch.len_utf8(), &replacement.to_string());
    }
    out
}

fn main() {
    let mut rng = SplitMix64(1);
    for &n in &[1_000usize, 2_000, 5_120] {
        let chunks = make_chunks(n, &mut rng);
        let mut std_map = HashMap::new();
        let mut fx_map = rustc_hash::FxHashMap::default();
        let mut mx_map: MxMap = HashMap::default();
        bench("std SipHash-1-3", &chunks, |c, t| intern_std(c, &mut std_map, t));
        bench("rustc-hash FxHasher", &chunks, |c, t| intern_fx(c, &mut fx_map, t));
        bench("MulXor (no dep)", &chunks, |c, t| intern_mx(c, &mut mx_map, t));
        assert_eq!(std_map.len(), fx_map.len());
        assert_eq!(std_map.len(), mx_map.len());
        println!();
    }

    // Denominator on the same box: the harness's diff_10mb shape.
    let a = sized_code(10 * 1024 * 1024);
    let b = scattered(&a);
    let rope_a = Rope::from_str(&a);
    let rope_b = Rope::from_str(&b);
    let config = DocumentConfig::default();
    let mut scratch = DiffScratch::new();
    let mut forward = true;
    let mut samples = Vec::new();
    for i in 0..33 {
        let ns = time_ns(|| {
            let r = if forward {
                diff_ropes(&rope_a, &b, &config, &mut scratch)
            } else {
                diff_ropes(&rope_b, &a, &config, &mut scratch)
            };
            forward = !forward;
            black_box(&r);
        });
        if i >= 3 {
            samples.push(ns);
        }
    }
    samples.sort_unstable();
    println!(
        "diff_10mb-shape (this probe): p50={:.3} ms min={:.3} ms p95={:.3} ms (n=30)",
        samples[15] as f64 / 1e6,
        samples[0] as f64 / 1e6,
        samples[28] as f64 / 1e6
    );
}
