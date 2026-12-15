// Shared body of `sjson-fr` / `sjson-nofr` (W29 xcut, item 2): serde_json's
// `float_roundtrip` cost in isolation (no scode crate in the graph, so the
// workspace's feature declaration cannot re-enable it): B = Value parse of a
// float-heavy payload, C = print(ryu)+parse round-trip mismatch counts for the
// float distributions BenchRecord carries, E = Vec<f64> parse of 100k floats.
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

fn summary(name: &str, samples_ns: &[u64]) {
    let mut s = samples_ns.to_vec();
    s.sort_unstable();
    let p = |q: usize| s[((q * (s.len() - 1)) / 100) as usize] as f64 / 1e6;
    println!(
        "{name:<34} p50={:.4} p95={:.4} min={:.4} ms (n={})",
        p(50),
        p(95),
        s[0] as f64 / 1e6,
        s.len()
    );
}

fn measure<F: FnMut()>(name: &str, mut op: F) {
    for _ in 0..3 {
        op();
    }
    let mut samples = Vec::with_capacity(30);
    for _ in 0..30 {
        let t = Instant::now();
        op();
        samples.push(t.elapsed().as_nanos() as u64);
    }
    summary(name, &samples);
}

fn float_json(count: usize, rng: &mut SplitMix64) -> String {
    let mut json = String::from("{\"items\":[");
    for i in 0..count {
        if i > 0 {
            json.push(',');
        }
        let short = (rng.next_u64() % 100_000) as f64 / 100.0;
        let long = f64::from_bits(rng.next_u64());
        let sci = (rng.next_u64() % 1_000_000) as f64 * 1e-7;
        json.push_str(&format!(
            "{{\"i\":{i},\"a\":{short:.2},\"b\":{long:?},\"c\":{sci:e}}}"
        ));
    }
    json.push_str("]}");
    json
}

fn main() {
    let has_fr = cfg!(feature = "fr");
    println!("serde_json float_roundtrip feature: {has_fr}");
    let mut rng = SplitMix64(7);

    // B: float-heavy payload through serde_json::Value.
    let mut rng = SplitMix64(7);
    let fjson = float_json(5_000, &mut rng);
    let mut checksum = 0u64;
    measure("B Value parse 5k objs x3 floats", || {
        let v: serde_json::Value = serde_json::from_str(&fjson).expect("float json");
        let items = v.get("items").and_then(|i| i.as_array()).map(Vec::len).unwrap_or(0);
        checksum = checksum.wrapping_add(items as u64);
    });
    assert_eq!(checksum, 5_000 * 33);
    println!("   payload bytes: {}", fjson.len());

    // C: BenchRecord-style round trips: BenchRecord carries samples (ns/1e6),
    // mean/stddev (sqrt), allocs_per_op/bytes_per_op (a/b ratios), mb_per_sec.
    // Count bitwise mismatches after print (ryu) + parse for each distribution.
    let mut rng = SplitMix64(42);
    let samples: Vec<f64> = (0..200_000)
        .map(|_| {
            let ns = 1_000 + rng.next_u64() % 5_000_000_000;
            ns as f64 / 1e6
        })
        .collect();
    let ratios: Vec<f64> = (0..200_000)
        .map(|_| (rng.next_u64() % 1_000_000) as f64 / (1.0 + (rng.next_u64() % 30) as f64))
        .collect();
    let sqrts: Vec<f64> = (0..200_000).map(|_| ((rng.next_u64() % 1_000_000_000) as f64).sqrt()).collect();
    let bits: Vec<f64> = (0..200_000)
        .map(|_| f64::from_bits(rng.next_u64()))
        .filter(|v| v.is_finite())
        .take(190_000)
        .collect();
    for (name, values) in [
        ("C1 samples ns/1e6", &samples),
        ("C2 ratios a/b (allocs_per_op)", &ratios),
        ("C3 sqrt (stddev)", &sqrts),
        ("C4 random-bit finite f64", &bits),
    ] {
        let text = serde_json::to_string(values).expect("serialize");
        let back: Vec<f64> = serde_json::from_str(&text).expect("parse");
        let mismatches = values
            .iter()
            .zip(&back)
            .filter(|(a, b)| a.to_bits() != b.to_bits())
            .count();
        let first = values
            .iter()
            .zip(&back)
            .find(|(a, b)| a.to_bits() != b.to_bits())
            .map(|(a, b)| format!("{a:?} -> {b:?}"))
            .unwrap_or_default();
        println!(
            "{name:<30} {mismatches}/{} values differ after print+parse {}",
            values.len(),
            first
        );
    }

    // E: isolated float parser: JSON array of 100k random-bit finite f64 -> Vec<f64>.
    let floats: Vec<f64> = (0..100_000)
        .map(|_| f64::from_bits(rng.next_u64()))
        .filter(|v| v.is_finite())
        .take(100_000)
        .collect();
    let ftext = serde_json::to_string(&floats).expect("serialize");
    let mut sum = 0f64;
    measure("E Vec<f64> parse 100k floats", || {
        let v: Vec<f64> = serde_json::from_str(&ftext).expect("parse floats");
        sum += v.iter().sum::<f64>();
    });
    println!("   payload bytes: {}, sanity sum {sum}", ftext.len());

    let _ = rng.next_u64();
}
