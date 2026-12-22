use std::hint::black_box;
use std::time::{Duration, Instant};
fn pct(sorted: &[f64], q: f64) -> f64 {
    if sorted.is_empty() { return 0.0; }
    let i = ((sorted.len() as f64 - 1.0) * q).round() as usize;
    sorted[i.min(sorted.len() - 1)]
}
fn report(name: &str, mut durs: Vec<Duration>) {
    durs.sort();
    let us: Vec<f64> = durs.iter().map(|d| d.as_secs_f64() * 1e6).collect();
    println!("RESULT {name} p50_us={:.1} p95_us={:.1} min_us={:.1} n={}", pct(&us, 0.5), pct(&us, 0.95), pct(&us, 0.0), durs.len());
}
fn bench<F: FnMut() -> usize>(name: &str, iters: usize, mut f: F) {
    for _ in 0..3 { black_box(f()); }
    let mut durs = Vec::with_capacity(iters);
    for _ in 0..iters {
        let t = Instant::now();
        let r = f();
        durs.push(t.elapsed());
        black_box(r);
    }
    report(name, durs);
}
fn diag_envelope_json(n: usize) -> Vec<u8> {
    let mut s = String::from("{\"jsonrpc\":\"2.0\",\"method\":\"textDocument/publishDiagnostics\",\"params\":{\"uri\":\"file:///fixture.rs\",\"version\":3,\"diagnostics\":[");
    for i in 0..n {
        if i > 0 { s.push(','); }
        s.push_str(&format!("{{\"range\":{{\"start\":{{\"line\":{i},\"character\":0}},\"end\":{{\"line\":{i},\"character\":4}}}},\"severity\":2,\"message\":\"warning number {i} with some text\",\"source\":\"bench\"}}"));
    }
    s.push_str("]}}");
    s.into_bytes()
}
fn main() {
    let fpv: Vec<f64> = (0..100_000u32).map(|i| i as f64 * 0.137 + 0.5).collect();
    let fp = serde_json::to_vec(&fpv).unwrap();
    let ipv: Vec<u32> = (0..100_000u32).collect();
    let ip = serde_json::to_vec(&ipv).unwrap();
    let diag = diag_envelope_json(5000);
    bench("oracle_memcpy_floatpayload_nofloatfeature", 30, || { let v = fp.clone(); black_box(&v); v.len() });
    bench("json_parse_floats_100k_nofloatfeature", 20, || {
        let v: Vec<f64> = serde_json::from_slice(&fp).unwrap();
        v.len()
    });
    bench("json_parse_floats_to_string_100k_nofloatfeature", 20, || {
        serde_json::to_string(&fpv).unwrap().len()
    });
    bench("json_parse_ints_100k_nofloatfeature", 20, || {
        let v: Vec<u32> = serde_json::from_slice(&ip).unwrap();
        v.len() + v[99_999] as usize
    });
    bench("json_parse_diag_envelope_ints_only_nofloatfeature", 30, || {
        let v: serde_json::Value = serde_json::from_slice(&diag).unwrap();
        v.as_object().map(|o| o.len()).unwrap_or(0)
    });
}
