use std::time::Instant;

fn fnv1a(bytes: &[u8]) -> u64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for &byte in bytes {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    hash
}

fn lane8(bytes: &[u8]) -> u64 {
    const SEED: u64 = 0x51_7c_c1_b7_27_22_0a_95;
    let mut hash: u64 = 0;
    let mut chunks = bytes.chunks_exact(8);
    for c in &mut chunks {
        let v = u64::from_le_bytes([c[0], c[1], c[2], c[3], c[4], c[5], c[6], c[7]]);
        hash = (hash.rotate_left(5) ^ v).wrapping_mul(SEED);
    }
    let rem = chunks.remainder();
    let mut tail: u64 = 0;
    for (i, &b) in rem.iter().enumerate() {
        tail |= u64::from(b) << (8 * i);
    }
    (hash.rotate_left(5) ^ tail ^ (rem.len() as u64)).wrapping_mul(SEED)
    ^ u64::try_from(bytes.len()).unwrap_or(0)
}

fn lane32(bytes: &[u8]) -> u64 {
    const SEED: u64 = 0x51_7c_c1_b7_27_22_0a_95;
    let mut h0: u64 = 0;
    let mut h1: u64 = 0x9e37_79b9_7f4a_7c15;
    let mut h2: u64 = 0xc2b2_ae3d_27d4_eb4f;
    let mut h3: u64 = 0x1656_67b1_9e37_79f9;
    let mut chunks = bytes.chunks_exact(32);
    for c in &mut chunks {
        h0 = (h0.rotate_left(5) ^ u64::from_le_bytes([c[0], c[1], c[2], c[3], c[4], c[5], c[6], c[7]])).wrapping_mul(SEED);
        h1 = (h1.rotate_left(5) ^ u64::from_le_bytes([c[8], c[9], c[10], c[11], c[12], c[13], c[14], c[15]])).wrapping_mul(SEED);
        h2 = (h2.rotate_left(5) ^ u64::from_le_bytes([c[16], c[17], c[18], c[19], c[20], c[21], c[22], c[23]])).wrapping_mul(SEED);
        h3 = (h3.rotate_left(5) ^ u64::from_le_bytes([c[24], c[25], c[26], c[27], c[28], c[29], c[30], c[31]])).wrapping_mul(SEED);
    }
    let rem = chunks.remainder();
    let mut tail: u64 = 0;
    for (i, &b) in rem.iter().enumerate() {
        tail |= u64::from(b) << (8 * (i % 8));
    }
    let mut h = (h0.rotate_left(5) ^ h1) ^ (h2.rotate_left(11) ^ h3);
    h = (h ^ tail ^ (rem.len() as u64)).wrapping_mul(SEED);
    h ^ u64::try_from(bytes.len()).unwrap_or(0)
}

fn bench<F: FnMut(&[u8]) -> u64>(name: &str, mut f: F, data: &[u8]) {
    for _ in 0..20 {
        std::hint::black_box(f(std::hint::black_box(data)));
    }
    let mut samples = Vec::with_capacity(300);
    for _ in 0..300 {
        let t = Instant::now();
        std::hint::black_box(f(std::hint::black_box(data)));
        samples.push(t.elapsed().as_secs_f64() * 1e3);
    }
    samples.sort_by(|a, b| a.total_cmp(b));
    println!(
        "HASH {name} n=300 p50={:.3} min={:.3} p95={:.3} unit=ms value={:#x}",
        samples[150],
        samples[0],
        samples[285.min(samples.len() - 1)],
        f(data)
    );
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let _ = &args;
    let mut data = Vec::with_capacity(1024 * 1024);
    let mut line_no = 0usize;
    while data.len() < 1024 * 1024 {
        data.extend_from_slice(format!("line {line_no:06} some reasonably ordinary content here\n").as_bytes());
        line_no += 1;
    }
    data.truncate(1024 * 1024);
    bench("fnv1a_replica", fnv1a, &data);
    bench("lane8", lane8, &data);
    bench("lane32x4", lane32, &data);
    let mut dst = vec![0u8; 1024 * 1024];
    bench("memcpy_oracle_as_hash", |b: &[u8]| { dst.copy_from_slice(b); u64::from(dst[7]) }, &data);
    for size in [0usize, 1, 7, 8, 9, 31, 32, 33, 1000] {
        let s = &data[..size.min(data.len())];
        println!("HASHVEC size={size} fnv={:#x} lane8={:#x} lane32={:#x}", fnv1a(s), lane8(s), lane32(s));
    }
}