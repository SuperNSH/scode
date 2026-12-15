// Shared body of `ropey-simd` / `ropey-nosimd` (W29 xcut, item 2): ropey 1.6.1's
// `simd` feature only forwards to `str_indices/simd` (SSE2 `__m128i` byte chunks
// on x86_64 via stable `core::arch`, NEON on aarch64; `str_indices-0.4.4/src/
// byte_chunk.rs:8-16`). Measures the ropey calls scode-doc makes on its hot
// paths: Rope::from_str (counts line breaks + chars), byte_to_char /
// char_to_byte (count chars over one chunk), len_lines, and a full chunk scan.
use std::hint::black_box;
use std::time::Instant;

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

fn bench(name: &str, bytes: usize, mut op: impl FnMut()) {
    for _ in 0..3 {
        op();
    }
    let mut s = Vec::with_capacity(30);
    for _ in 0..30 {
        let t = Instant::now();
        op();
        s.push(t.elapsed().as_nanos() as u64);
    }
    s.sort_unstable();
    println!(
        "{name:<34} p50={:.4} ms  min={:.4} ms  p95={:.4} ms  ({:.2} GiB/s at p50)",
        s[15] as f64 / 1e6,
        s[0] as f64 / 1e6,
        s[28] as f64 / 1e6,
        bytes as f64 / (s[15] as f64) / 1.073741824
    );
}

fn main() {
    let on = cfg!(feature = "rs");
    println!("ropey simd feature: {on}");
    let text = sized_code(10 * 1024 * 1024);
    let n = text.len();
    bench("Rope::from_str 10 MiB", n, || {
        let r = ropey::Rope::from_str(black_box(&text));
        black_box(r.len_lines());
    });
    let rope = ropey::Rope::from_str(&text);
    bench("len_lines (cached)", n, || {
        black_box(rope.len_lines());
    });
    bench("byte_to_char mid (1 chunk)", 64 * 1024, || {
        let mut acc = 0usize;
        for i in 0..1000 {
            acc = acc.wrapping_add(rope.byte_to_char(black_box(n / 2 + i * 61 % 1000)));
        }
        black_box(acc);
    });
    bench("chunks() full scan", n, || {
        let mut acc = 0u64;
        for (i, c) in rope.chunks().enumerate() {
            acc = acc.wrapping_add(c.len() as u64).wrapping_add(i as u64);
        }
        black_box(acc);
    });
    bench("lines() full scan", n, || {
        let mut acc = 0u64;
        for l in rope.lines() {
            acc = acc.wrapping_add(l.len_bytes() as u64);
        }
        black_box(acc);
    });
}
