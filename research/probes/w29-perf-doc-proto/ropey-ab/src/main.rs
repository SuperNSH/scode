use std::hint::black_box;
use std::time::Instant;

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

fn bench<F: FnMut()>(name: &str, per: usize, samples: usize, f: &mut F) {
    for _ in 0..3 {
        for _ in 0..per {
            f();
        }
    }
    let mut times: Vec<u64> = Vec::with_capacity(samples);
    for _ in 0..samples {
        let t0 = Instant::now();
        for _ in 0..per {
            f();
        }
        times.push(t0.elapsed().as_nanos() as u64 / per as u64);
    }
    times.sort_unstable();
    let p50 = times[times.len() / 2];
    println!("RESULT {name} p50_ns={p50} min_ns={}", times[0]);
}

fn main() {
    let text = make_unicode_text(262_144);
    let rope = ropey::Rope::from_str(&text);
    println!("INFO chunks={} bytes={} chars={} utf16={}", rope.chunks().count(), rope.len_bytes(), rope.len_chars(), rope.len_utf16_cu());
    let mid_byte = text.len() / 2;
    let mid_char = rope.len_chars() / 2;
    let mid_line = rope.len_lines() / 2;
    let mut f = || {
        black_box(rope.len_utf16_cu());
    };
    bench("ropey_len_utf16_cu_unicode_256k", 2000, 30, &mut f);
    let mut g = || {
        black_box(rope.try_byte_to_char(black_box(mid_byte)).unwrap());
    };
    bench("ropey_try_byte_to_char_mid", 2000, 30, &mut g);
    let mut h = || {
        black_box(rope.try_char_to_byte(black_box(mid_char)).unwrap());
    };
    bench("ropey_try_char_to_byte_mid", 2000, 30, &mut h);
    let mut i = || {
        black_box(rope.try_line_to_byte(black_box(mid_line)).unwrap());
    };
    bench("ropey_try_line_to_byte_mid", 2000, 30, &mut i);
    let mut j = || {
        let mut total = 0usize;
        for chunk in rope.chunks() {
            total += chunk.len();
        }
        black_box(total);
    };
    bench("ropey_chunks_iter_256k", 200, 30, &mut j);
    let mut k = || {
        let r = ropey::Rope::from_str(black_box(&text));
        black_box(r.len_bytes());
        black_box(&r);
    };
    bench("ropey_from_str_unicode_256k", 50, 30, &mut k);
    let mut l = || {
        let mut r = rope.clone();
        r.try_insert(black_box(mid_char), "Z").unwrap();
        black_box(r.len_bytes());
    };
    bench("ropey_clone_insert_char_mid", 200, 30, &mut l);
    println!("DONE");
}