//! `scode-bench` — fixture generators, allocation accounting, deterministic
//! statistics, and the PRD 100 `schema: 1` result records that the app perf
//! harness is built on. This binary intentionally does not use
//! `scode-doc` yet: it provides the measurement infrastructure that later
//! `scode-doc` benches will consume.

mod alloc_tracker;
mod fixtures;
mod stats;

use alloc_tracker::{AllocDelta, AllocGuard, AllocSnapshot, CountingAllocator};
use fixtures::{
    SplitMix64, TraceStepKind, floor_char_boundary, generate_sorted_positions,
    generate_typing_trace, mixed_unicode, rust_lines, single_line_json, sized_code,
};
use stats::{
    BenchRecord, BuildInfo, ComparisonStatus, MachineInfo, StatsSummary, compare_records,
    mb_per_sec, ops_per_sec, percentile_u64, print_comparison_table,
};
use std::process::ExitCode;

#[global_allocator]
static GLOBAL_ALLOCATOR: CountingAllocator = CountingAllocator;

const USAGE: &str = "\
scode-bench - scode performance harness infrastructure (PRD 100)

Usage:
  scode-bench --self-test
      Verify fixture determinism, allocator counter accuracy, and
      stats/JSON serialization. Exits non-zero on the first failure.
  scode-bench --compare <baseline.json> <current.json>
      Print a current-vs-baseline p95 comparison table (delta %,
      speedup, REGRESSION flag over +5%). Files may hold one record
      object or an array of records (schema: 1).
  scode-bench --help
      Show this text.
";

fn check(cond: bool, msg: &str) -> Result<(), String> {
    if cond { Ok(()) } else { Err(msg.to_string()) }
}

fn self_test_allocator() -> Result<(), String> {
    // Exact single-threaded accounting: snapshot, allocate a known size,
    // snapshot, drop, snapshot. The `--self-test` path runs no other threads.
    let before = alloc_tracker::snapshot();
    let buf = vec![0xABu8; 4096];
    std::hint::black_box(&buf);
    let during = AllocSnapshot::now();
    let d = before.delta_until(during);
    check(d.alloc_count == 1, "alloc_count delta must be exactly 1")?;
    check(
        d.bytes_allocated == 4096,
        "bytes_allocated delta must be 4096",
    )?;
    check(
        d.net_bytes == 4096,
        "net_bytes must be +4096 while buffer is live",
    )?;
    check(
        during.peak_live_bytes >= during.live_bytes,
        "peak must cover live",
    )?;
    drop(buf);
    let after = AllocSnapshot::now();
    let d2 = AllocDelta::between(during, after);
    check(
        d2.dealloc_count == 1,
        "dealloc_count delta must be exactly 1",
    )?;
    check(
        d2.bytes_deallocated == 4096,
        "bytes_deallocated delta must be 4096",
    )?;
    check(
        after.live_bytes == before.live_bytes,
        "live bytes must return to baseline after drop",
    )?;

    // Realloc growth through Vec, measured with the RAII guard.
    let guard = AllocGuard::start();
    let guard_start = guard.start_snapshot();
    let mut v: Vec<u8> = Vec::with_capacity(16);
    v.resize(4096, 1);
    std::hint::black_box(&v);
    let g = guard.finish();
    check(
        g.live_bytes_start == guard_start.live_bytes,
        "guard start_snapshot must match delta start",
    )?;
    check(
        g.realloc_count >= 1,
        "Vec growth must realloc at least once",
    )?;
    check(
        g.bytes_allocated >= 4096,
        "realloc growth must account >= 4096 bytes",
    )?;
    check(g.allocs_per_op(1) >= 1.0, "guard allocs_per_op")?;
    drop(v);

    // Snapshot helpers agree, and peak reset lands on current live bytes.
    let s = AllocSnapshot::now();
    check(
        s.elapsed_since().live_bytes_start == s.live_bytes,
        "elapsed_since start",
    )?;
    alloc_tracker::reset_peak();
    let after_reset = AllocSnapshot::now();
    check(
        after_reset.peak_live_bytes <= after_reset.live_bytes.max(alloc_tracker::live_bytes()),
        "reset_peak must not leave a stale larger peak",
    )?;
    println!(
        "alloc_tracker: PASS (exact alloc/dealloc of 4096 B verified; realloc_count delta = {})",
        g.realloc_count
    );
    Ok(())
}

fn self_test_fixtures() -> Result<(), String> {
    // PRNG reference value (exercises the pub SplitMix64 API directly).
    let mut rng = SplitMix64::new(0);
    check(
        rng.next_u64() == 0xE220_A839_7B1D_CDAF,
        "SplitMix64 seed-0 first output",
    )?;

    let code10k = rust_lines(10_000);
    check(
        code10k == rust_lines(10_000),
        "rust_lines must be deterministic",
    )?;
    check(
        code10k.lines().count() == 10_000,
        "rust_lines(10k) line count",
    )?;
    let per_line = code10k.len() as f64 / 10_000.0;
    check(
        (40.0..=70.0).contains(&per_line),
        "rust_lines bytes/line must be 40..70",
    )?;
    check(
        rust_lines(100_000).lines().count() == 100_000,
        "rust_lines(100k) line count",
    )?;

    for target in [65_536usize, 262_144, 1_000_000, 10_000_000] {
        check(
            sized_code(target).len() == target,
            "sized_code must be exact-size",
        )?;
    }
    check(
        sized_code(100_000) == sized_code(100_000),
        "sized_code determinism",
    )?;

    let mixed = mixed_unicode(1_000);
    check(mixed == mixed_unicode(1_000), "mixed_unicode determinism")?;
    check(mixed.lines().count() == 1_000, "mixed_unicode line count")?;
    check(mixed.contains('\u{4f60}'), "mixed_unicode must contain CJK")?;
    check(
        mixed.contains('\u{1f600}'),
        "mixed_unicode must contain 4-byte emoji",
    )?;
    check(
        mixed.contains('\u{301}'),
        "mixed_unicode must contain combining marks",
    )?;
    check(mixed.contains("\r\n"), "mixed_unicode must contain CRLF")?;

    let json = single_line_json(1_000_000);
    check(
        json.len() == 1_000_000,
        "single_line_json must be exact-size",
    )?;
    check(
        !json.contains('\n') && !json.contains('\r'),
        "single_line_json must be one line",
    )?;
    check(
        serde_json::from_str::<serde_json::Value>(&json).is_ok(),
        "single_line_json must parse as JSON",
    )?;
    check(
        single_line_json(5_000_000).len() == 5_000_000,
        "single_line_json 5 MB exact",
    )?;

    let crlf = fixtures::crlf_document(1_000);
    check(crlf.lines().count() == 1_000, "crlf_document line count")?;
    check(
        !crlf.replace("\r\n", "").contains('\n'),
        "crlf_document must have no bare LF",
    )?;

    // Typing trace: determinism, replay validity, all step kinds present.
    let base = rust_lines(100);
    let trace = generate_typing_trace(&base, 2_000, 42);
    check(
        trace == generate_typing_trace(&base, 2_000, 42),
        "typing trace determinism",
    )?;
    check(
        trace != generate_typing_trace(&base, 2_000, 43),
        "typing trace must depend on seed",
    )?;
    let mut doc = base.clone();
    let (mut ins, mut back, mut paste, mut split, mut jump, mut fmt) =
        (false, false, false, false, false, false);
    for step in &trace {
        check(
            step.offset <= doc.len() && doc.is_char_boundary(step.offset),
            "trace offset validity",
        )?;
        match &step.kind {
            TraceStepKind::InsertChar(_) => ins = true,
            TraceStepKind::Backspace => back = true,
            TraceStepKind::PasteWord(_) => paste = true,
            TraceStepKind::SplitLine => split = true,
            TraceStepKind::Jump(_) => jump = true,
            TraceStepKind::FormatBurst(_) => fmt = true,
        }
        step.apply(&mut doc);
    }
    check(
        ins && back && paste && split && jump && fmt,
        "typing trace must mix all step kinds",
    )?;

    // Sorted diagnostic-storm positions.
    let text = rust_lines(1_000);
    let positions = generate_sorted_positions(&text, 5_000, 7);
    check(positions.len() == 5_000, "sorted positions count")?;
    check(
        positions.windows(2).all(|w| w[0] <= w[1]),
        "sorted positions must be ascending",
    )?;
    check(
        positions
            .iter()
            .all(|&p| p <= text.len() && text.is_char_boundary(p)),
        "sorted positions must be char boundaries",
    )?;
    check(
        positions == generate_sorted_positions(&text, 5_000, 7),
        "sorted positions determinism",
    )?;
    check(
        floor_char_boundary("a\u{4f60}b", 2) == 1,
        "floor_char_boundary",
    )?;

    println!(
        "fixtures: PASS (rust_lines(10k) = {} B, {:.1} B/line; mixed_unicode(1k) = {} B; 1 MB JSON parses; trace kinds all present)",
        code10k.len(),
        per_line,
        mixed.len()
    );
    Ok(())
}

fn self_test_stats() -> Result<(), String> {
    let samples: Vec<u64> = (1..=100).collect();
    let s = StatsSummary::from_samples_ns(&samples).ok_or("summary for 1..=100")?;
    check(
        s.count == 100 && s.min_ns == 1 && s.max_ns == 100,
        "summary extremes",
    )?;
    check(
        s.p50_ns == 50 && s.p95_ns == 95 && s.p99_ns == 99,
        "summary percentiles (nearest-rank)",
    )?;
    check((s.mean_ns - 50.5).abs() < 1e-9, "summary mean")?;
    check(
        s.stddev_ns > 28.0 && s.stddev_ns < 30.0,
        "summary population stddev",
    )?;
    check(s.outliers_3x_median == 0, "no outliers in 1..=100")?;
    check(
        percentile_u64(&samples, 50.0) == Some(50),
        "percentile_u64 helper",
    )?;
    check(
        StatsSummary::percentile_ns(&samples, 95.0) == Some(95),
        "percentile_ns helper",
    )?;

    // Outliers are reported, never silently dropped.
    let mut with_outlier = vec![10u64; 30];
    with_outlier.push(1_000);
    let o = StatsSummary::from_samples_ns(&with_outlier).ok_or("outlier summary")?;
    check(
        o.count == 31 && o.max_ns == 1_000,
        "outlier must remain in count/max",
    )?;
    check(
        o.outliers_3x_median == 1 && o.outlier_samples_ns == vec![1_000],
        "outlier reporting",
    )?;

    check(
        mb_per_sec(1_000_000.0, 1_000_000_000.0) == 1.0,
        "mb_per_sec (MB = 10^6 B)",
    )?;
    check(ops_per_sec(2.0, 1_000_000_000.0) == 2.0, "ops_per_sec")?;
    check(
        s.mb_per_sec(1_000_000.0) > 0.0 && s.ops_per_sec() > 0.0,
        "summary throughput helpers",
    )?;

    // BenchRecord: ns -> ms conversion, alloc delta wiring, JSON round-trip.
    let guard = AllocGuard::start();
    let scratch = vec![0u8; 2048];
    std::hint::black_box(&scratch);
    let delta = guard.finish();
    let mut record = BenchRecord::from_ns_samples(
        "self-test",
        "keystroke_10k",
        "keystroke_to_paint_ms",
        "10k-rust",
        "ms",
        &[12_000_000, 12_100_000, 12_400_000],
    );
    record.set_alloc_delta(&delta, 3);
    check((record.p50 - 12.1).abs() < 1e-9, "BenchRecord ms p50")?;
    check(record.schema == 1, "BenchRecord schema must be 1")?;
    check(
        record.bytes_per_op >= 0.0 && record.allocs_per_op >= 0.0,
        "alloc per-op fields",
    )?;
    let json = record.to_json_pretty().map_err(|e| e.to_string())?;
    for needle in [
        "\"schema\": 1",
        "\"allocs_per_op\"",
        "\"bytes_per_op\"",
        "\"p50\"",
    ] {
        check(
            json.contains(needle),
            "BenchRecord JSON must contain schema/alloc fields",
        )?;
    }
    let parsed = BenchRecord::from_json_str(&json).map_err(|e| e.to_string())?;
    check(
        parsed == record,
        "BenchRecord JSON round-trip must be lossless",
    )?;
    drop(scratch);

    // Comparison table: exact delta/speedup and the >5% regression flag.
    let mut baseline = BenchRecord::new(
        "base",
        "keystroke_10k",
        "keystroke_to_paint_ms",
        "10k-rust",
        "ms",
        vec![10.0],
    );
    baseline.p95 = 10.0;
    baseline.machine = MachineInfo::unknown();
    baseline.build = BuildInfo::unknown();
    let mut current = BenchRecord::new(
        "cur",
        "keystroke_10k",
        "keystroke_to_paint_ms",
        "10k-rust",
        "ms",
        vec![11.0],
    );
    current.p95 = 11.0;
    current = current.with_allocs_per_op(1.0, 128.0);
    let rows = compare_records(
        std::slice::from_ref(&baseline),
        std::slice::from_ref(&current),
    );
    check(
        rows.len() == 1 && rows[0].status == ComparisonStatus::Regressed && rows[0].is_regression(),
        "comparison must flag +10% p95 as regression",
    )?;
    check(
        stats::comparison_table(&[current.clone()], &[baseline.clone()]).contains("REGRESSION"),
        "comparison_table must render the regression flag",
    )?;
    check(
        (rows[0].delta_percent.unwrap() - 10.0).abs() < 1e-9,
        "delta percent exact",
    )?;
    check(
        (rows[0].speedup.unwrap() - 10.0 / 11.0).abs() < 1e-12,
        "speedup exact",
    )?;
    println!("comparison (self-test fixture: baseline p95 10.00 -> current 11.00):");
    stats::print_comparison(&[current], &[baseline]);

    // Baseline loading accepts the written single-record file shape.
    let tmp =
        std::env::temp_dir().join(format!("scode-bench-selftest-{}.json", std::process::id()));
    record.write_json(&tmp).map_err(|e| e.to_string())?;
    let loaded = stats::load_baseline_records(&tmp).map_err(|e| e.to_string())?;
    let _ = std::fs::remove_file(&tmp);
    check(
        loaded.len() == 1 && loaded[0].scenario == "keystroke_10k",
        "baseline load round-trip",
    )?;

    println!(
        "stats: PASS (percentiles/mean/stddev/outliers, throughput, schema-1 JSON round-trip, comparison flagging)"
    );
    Ok(())
}

fn run_self_test() -> Result<(), String> {
    self_test_allocator()?;
    self_test_fixtures()?;
    self_test_stats()?;
    println!("self-test: PASS");
    Ok(())
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().collect();
    let rest: Vec<&str> = args.iter().skip(1).map(String::as_str).collect();
    let rest: &[&str] = &rest;
    match rest {
        [] | ["--help"] | ["-h"] => {
            print!("{USAGE}");
            ExitCode::SUCCESS
        }
        ["--self-test"] => match run_self_test() {
            Ok(()) => ExitCode::SUCCESS,
            Err(e) => {
                eprintln!("self-test: FAIL: {e}");
                ExitCode::FAILURE
            }
        },
        ["--compare", baseline_path, current_path] => {
            match run_compare(baseline_path, current_path) {
                Ok(()) => ExitCode::SUCCESS,
                Err(e) => {
                    eprintln!("compare: FAIL: {e}");
                    ExitCode::FAILURE
                }
            }
        }
        _ => {
            eprint!("unknown arguments\n\n{USAGE}");
            ExitCode::from(2)
        }
    }
}

fn run_compare(baseline_path: &str, current_path: &str) -> Result<(), Box<dyn std::error::Error>> {
    let baseline = stats::load_baseline_records(baseline_path)?;
    let current = stats::load_records(current_path)?;
    let rows = compare_records(&baseline, &current);
    print_comparison_table(&rows);
    Ok(())
}
