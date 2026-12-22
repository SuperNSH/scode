//! `scode-bench` — fixture generators, allocation accounting, deterministic
//! statistics, the PRD 100 `schema: 1` result records, and the scenario
//! harness (PRD 100 section 4, layer 4) that measures `scode-doc` plus
//! syntax / index / workspace / LSP core scenarios with p50/p95/p99
//! latencies and allocation accounting. The
//! app/UI parts of layer 4 do not exist yet and are out of scope here.

mod alloc_tracker;
mod audit;
mod fixtures;
mod scenarios;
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
scode-bench - scode root-core performance harness (PRD 100)

Usage:
  scode-bench --self-test
      Verify fixture determinism, allocator counter accuracy,
      stats/JSON serialization, and every scenario at tiny scale.
      Exits non-zero on the first failure.
  scode-bench --scenario <name> [--scenario <name> ...]
              [--audit] [--json <out.json>] [--compare <baseline.json>]
      Run the named root-core scenarios (repeatable) and print one
      summary line per record (p50/p95/p99, allocs/op, bytes/op,
      outlier count, sample count).
  scode-bench --all [--audit] [--json <out.json>]
              [--compare <baseline.json>]
      Run every scenario.
  scode-bench --compare <baseline.json> <current.json>
      Print a current-vs-baseline p95 comparison table (delta %,
      speedup, REGRESSION flag over +5%) for two existing files.
      Files may hold one record object or an array of records
      (schema: 1). --compare with a single file instead runs the
      selected scenarios first and compares the fresh records.
  scode-bench --help
      Show this text.

Scenarios:
  observe_typing_10k_lines   typing trace replay on rust_lines(10k)
  observe_typing_large       same at 1 MiB and 10 MiB (two records)
  diff_256kb_scattered       scattered diff at 256 KiB
  diff_10mb                  scattered diff at 10 MiB
  diff_single_line_5mb       scattered diff on a 5 MiB single line
  coords_batch_5k            5,000 offsets to LineCol on 10k lines
  apply_local_echo_reconcile 1,000 apply_local + echo observe pairs
  snapshot_10mb              snapshot() cost/memory at 10 MiB
  syntax_initial_highlight_1k  open+highlight on rust_lines(1k)
  syntax_reparse_1char_1k    1-char error-free comment edit+reparse (320 edits)
  syntax_typing_error_doc_1k sequential 1-char inserts on an error doc (1k lines)
  syntax_typing_error_doc_10k same fixture at 10k lines
  syntax_typing_error_doc_50k same fixture at 50k lines
  syntax_register_pack       compile+register the builtin rust pack
  syntax_first_highlight_cold  one-time lazy highlights compile on first highlight
  index_100k_warm            second open of the cached 100k-file tree
  quick_open_100k            quick-open queries on the warm 100k index
  workspace_save_1mb         atomic 1 MiB save (fsync file+dir)
  workspace_detect_encoding_1mb  detect on 1 MiB UTF-8 + UTF-16LE
  lsp_client_overhead        encode+decode vs in-process mock reply
  lsp_diagnostics_5k         5k JSON diagnostics to typed records
  find_next_10mb_literal     in-document literal find on a 10 MB / 100k-line fixture
  find_next_10mb_regex       in-document regex find on the same fixture
  list_dir_flat_100k_root       explorer list_dir_stream cold first page on a flat 100k-file root
  list_dir_flat_100k_root_warm  explorer list_dir_stream warm index first page on the same root
  classify_sparse_400mb        scode-app classify_path on a 400 MiB sparse binary (<= 64 KiB head read)
  classify_text_64k            scode-app classify_path on a 64 KiB text file (reported, no budget)
  typing_replay              brief fixtures: insert/backspace pairs at first/mid/last row
  typing_replay_shared       shared-document pairs through scode-app (syntax + mock LSP didChange)
                             on delta (apply_local) vs echo (observe whole value), plus
                             1 MiB paste, same-length replacement, memcpy oracle

Options:
  --audit            Print the PRD budget audit table (one line per row
                     with fixture, load, p50/min/p95 and method); exit 1
                     if any row FAILs (JSON is still written first).
  --json <out.json>  Write a schema-1 BenchRecord array to <out.json>.
  With --audit, --json, or single-file --compare but no scenario
  selection, --all is implied. Unknown arguments exit 2.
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

    for (size, width) in fixtures::REPLAY_CASES {
        let bytes = fixtures::replay_fixture_bytes(size, width);
        check(bytes.len() == size, "replay fixture exact size")?;
        check(
            *bytes.last().expect("non-empty replay fixture") == b' ',
            "replay fixture last byte space",
        )?;
    }
    check(
        fixtures::replay_fixture(4096, 64).len() == 4096,
        "replay_fixture String exact size",
    )?;
    check(
        fixtures::sha256_hex(b"abc")
            == "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad",
        "sha256 abc vector",
    )?;
    let find_text = fixtures::find_fixture_text(100, 8_192);
    check(
        find_text.len() == 8_192 && find_text.lines().count() == 100,
        "find fixture exact bytes/lines",
    )?;
    check(
        find_text.matches("needle12345").count() == 10,
        "find fixture match count",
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

fn self_test_scenarios() -> Result<(), String> {
    let tiny = scenarios::ScenarioScale::tiny();
    let mut records: Vec<BenchRecord> = Vec::new();
    for name in scenarios::ALL_SCENARIOS {
        let mut recs = scenarios::run_scenario(name, &tiny)?;
        check(!recs.is_empty(), "tiny scenario must produce a record")?;
        records.append(&mut recs);
    }
    check(
        records.len()
            == 28
                + scenarios::typing_replay_record_count(&tiny)
                + scenarios::typing_replay_shared_record_count(&tiny),
        "tiny scenario record count",
    )?;
    for record in &records {
        check(
            record.schema == 1 && !record.samples.is_empty(),
            "tiny scenario record shape",
        )?;
    }

    // Audit verdict logic on a synthetic in-budget record.
    let mut synthetic =
        BenchRecord::new("self-test", "diff_10mb", "diff_ms", "tiny", "ms", vec![1.0]);
    synthetic.p95 = 1.0;
    let rows = audit::audit_records(&[synthetic]);
    check(
        rows.len() == 1 && rows[0].verdict == audit::Verdict::Pass,
        "audit verdict logic",
    )?;

    // JSON array round-trip: loaded records compare Unchanged
    // against the records they were written from.
    let json = serde_json::to_string_pretty(&records).map_err(|e| e.to_string())?;
    let loaded: Vec<BenchRecord> = serde_json::from_str(&json).map_err(|e| e.to_string())?;
    check(loaded == records, "scenario JSON array round-trip")?;
    let rows = compare_records(&loaded, &records);
    check(
        rows.len() == records.len()
            && rows
                .iter()
                .all(|row| row.status == ComparisonStatus::Unchanged),
        "compare_records on round-tripped records must be Unchanged",
    )?;
    println!(
        "scenarios: PASS ({} tiny records, audit verdict logic, JSON array round-trip through compare_records)",
        records.len()
    );
    Ok(())
}

fn run_self_test() -> Result<(), String> {
    self_test_allocator()?;
    self_test_fixtures()?;
    self_test_stats()?;
    self_test_scenarios()?;
    println!("self-test: PASS");
    Ok(())
}

/// Resolved CLI mode.
#[derive(Debug, PartialEq, Eq)]
enum Mode {
    Help,
    SelfTest,
    CompareFiles {
        baseline: String,
        current: String,
    },
    Run {
        scenarios: Vec<String>,
        audit: bool,
        json: Option<String>,
        compare_baseline: Option<String>,
    },
}

fn push_unique(names: &mut Vec<String>, name: &str) {
    if !names.iter().any(|existing| existing == name) {
        names.push(name.to_string());
    }
}

/// Parse CLI arguments (without the program name). `--compare` takes
/// a following non-flag argument as its current file (the existing
/// two-file mode); a single `--compare <baseline.json>` instead runs
/// the selected scenarios and compares the fresh records. When
/// `--audit`, `--json`, or single-file `--compare` is given without
/// a scenario selection, `--all` is implied.
fn parse_args(args: &[String]) -> Result<Mode, String> {
    let mut self_test = false;
    let mut all = false;
    let mut audit_flag = false;
    let mut requested: Vec<String> = Vec::new();
    let mut json: Option<String> = None;
    let mut compare_baseline: Option<String> = None;
    let mut compare_current: Option<String> = None;

    let mut i = 0usize;
    while i < args.len() {
        let arg = args[i].as_str();
        match arg {
            "--help" | "-h" => return Ok(Mode::Help),
            "--self-test" => {
                if self_test {
                    return Err("duplicate --self-test".to_string());
                }
                self_test = true;
            }
            "--all" => all = true,
            "--audit" => audit_flag = true,
            "--scenario" => {
                i += 1;
                let Some(value) = args.get(i) else {
                    return Err("--scenario requires a scenario name".to_string());
                };
                requested.push(value.clone());
            }
            "--json" => {
                if json.is_some() {
                    return Err("duplicate --json".to_string());
                }
                i += 1;
                let Some(value) = args.get(i) else {
                    return Err("--json requires an output path".to_string());
                };
                json = Some(value.clone());
            }
            "--compare" => {
                if compare_baseline.is_some() {
                    return Err("duplicate --compare".to_string());
                }
                i += 1;
                let Some(value) = args.get(i) else {
                    return Err("--compare requires a baseline.json path".to_string());
                };
                compare_baseline = Some(value.clone());
                if let Some(next) = args.get(i + 1)
                    && !next.starts_with('-')
                {
                    i += 1;
                    compare_current = Some(args[i].clone());
                }
            }
            other if other.starts_with('-') => {
                return Err(format!("unknown argument {other:?}"));
            }
            other => {
                return Err(format!("unexpected argument {other:?}"));
            }
        }
        i += 1;
    }

    if self_test
        && (all
            || audit_flag
            || !requested.is_empty()
            || json.is_some()
            || compare_baseline.is_some())
    {
        return Err(
            "--self-test cannot be combined with --all, --scenario, --audit, --json, or --compare"
                .to_string(),
        );
    }
    if compare_current.is_some() && (all || audit_flag || !requested.is_empty() || json.is_some()) {
        return Err(
            "--compare <baseline.json> <current.json> cannot be combined with --all, --scenario, --audit, or --json"
                .to_string(),
        );
    }
    for name in &requested {
        if !scenarios::is_known_scenario(name) {
            return Err(format!(
                "unknown scenario {name:?}; known scenarios: {}",
                scenarios::ALL_SCENARIOS.join(", ")
            ));
        }
    }

    let mut names: Vec<String> = Vec::new();
    for name in &requested {
        push_unique(&mut names, name);
    }
    if all {
        for name in scenarios::ALL_SCENARIOS {
            push_unique(&mut names, name);
        }
    }
    if names.is_empty() && (audit_flag || json.is_some() || compare_baseline.is_some()) {
        for name in scenarios::ALL_SCENARIOS {
            push_unique(&mut names, name);
        }
    }

    if let Some(current) = compare_current {
        return Ok(Mode::CompareFiles {
            baseline: compare_baseline.expect("compare current implies a baseline"),
            current,
        });
    }
    if self_test {
        return Ok(Mode::SelfTest);
    }
    if names.is_empty() {
        if args.is_empty() {
            return Ok(Mode::Help);
        }
        return Err("no scenario selected; use --all or --scenario <name>".to_string());
    }
    Ok(Mode::Run {
        scenarios: names,
        audit: audit_flag,
        json,
        compare_baseline,
    })
}

fn print_record_summary(record: &BenchRecord) {
    let outliers = if record.p50 > 0.0 {
        record
            .samples
            .iter()
            .filter(|&&value| value > 3.0 * record.p50)
            .count()
    } else {
        0
    };
    println!(
        "{} {} fixture={} p50={:.4} p95={:.4} p99={:.4} {} allocs/op={:.2} bytes/op={:.1} outliers={} n={}",
        record.scenario,
        record.metric,
        record.fixture,
        record.p50,
        record.p95,
        record.p99,
        record.unit,
        record.allocs_per_op,
        record.bytes_per_op,
        outliers,
        record.samples.len()
    );
}

fn write_records_json(
    path: &str,
    records: &[BenchRecord],
) -> Result<(), Box<dyn std::error::Error>> {
    if let Some(parent) = std::path::Path::new(path).parent()
        && !parent.as_os_str().is_empty()
    {
        std::fs::create_dir_all(parent)?;
    }
    let text = serde_json::to_string_pretty(records)?;
    std::fs::write(path, text)?;
    Ok(())
}

fn run_scenarios_mode(
    names: &[String],
    audit_flag: bool,
    json: Option<String>,
    compare_baseline: Option<String>,
) -> Result<ExitCode, Box<dyn std::error::Error>> {
    let refs: Vec<&str> = names.iter().map(String::as_str).collect();
    let records = scenarios::run_scenarios(&refs, &scenarios::ScenarioScale::default())
        .map_err(|e| -> Box<dyn std::error::Error> { e.into() })?;
    for record in &records {
        print_record_summary(record);
    }
    if let Some(path) = &json {
        write_records_json(path, &records)?;
        println!("wrote {} records to {path}", records.len());
    }
    if let Some(baseline_path) = &compare_baseline {
        let baseline = stats::load_baseline_records(baseline_path)?;
        let rows = compare_records(&baseline, &records);
        print_comparison_table(&rows);
    }
    let mut exit = ExitCode::SUCCESS;
    if audit_flag {
        let rows = audit::audit_records(&records);
        audit::print_audit_table(&rows);
        if audit::has_failures(&rows) {
            exit = ExitCode::FAILURE;
        }
    }
    Ok(exit)
}

#[cfg(test)]
#[test]
fn mock_server_entry() {
    scode_lsp::mock_server::maybe_run_mock_server();
}

fn main() -> ExitCode {
    if std::env::var_os("SCODE_MOCK_LSP").is_some() {
        scode_lsp::mock_server::maybe_run_mock_server();
        return ExitCode::SUCCESS;
    }
    let args: Vec<String> = std::env::args().skip(1).collect();
    match parse_args(&args) {
        Err(e) => {
            eprintln!("{e}\n\n{USAGE}");
            ExitCode::from(2)
        }
        Ok(Mode::Help) => {
            print!("{USAGE}");
            ExitCode::SUCCESS
        }
        Ok(Mode::SelfTest) => match run_self_test() {
            Ok(()) => ExitCode::SUCCESS,
            Err(e) => {
                eprintln!("self-test: FAIL: {e}");
                ExitCode::FAILURE
            }
        },
        Ok(Mode::CompareFiles { baseline, current }) => match run_compare(&baseline, &current) {
            Ok(()) => ExitCode::SUCCESS,
            Err(e) => {
                eprintln!("compare: FAIL: {e}");
                ExitCode::FAILURE
            }
        },
        Ok(Mode::Run {
            scenarios: names,
            audit: audit_flag,
            json,
            compare_baseline,
        }) => match run_scenarios_mode(names.as_slice(), audit_flag, json, compare_baseline) {
            Ok(code) => code,
            Err(e) => {
                eprintln!("scode-bench: FAIL: {e}");
                ExitCode::FAILURE
            }
        },
    }
}

fn run_compare(baseline_path: &str, current_path: &str) -> Result<(), Box<dyn std::error::Error>> {
    let baseline = stats::load_baseline_records(baseline_path)?;
    let current = stats::load_records(current_path)?;
    let rows = compare_records(&baseline, &current);
    print_comparison_table(&rows);
    Ok(())
}

#[cfg(test)]
mod cli_tests {
    use super::*;

    fn args(items: &[&str]) -> Vec<String> {
        items.iter().map(|item| item.to_string()).collect()
    }

    fn all_names() -> Vec<String> {
        crate::scenarios::ALL_SCENARIOS
            .iter()
            .map(|name| name.to_string())
            .collect()
    }

    #[test]
    fn parses_help_and_self_test() {
        assert_eq!(parse_args(&args(&[])), Ok(Mode::Help));
        assert_eq!(parse_args(&args(&["--help"])), Ok(Mode::Help));
        assert_eq!(parse_args(&args(&["-h"])), Ok(Mode::Help));
        assert_eq!(parse_args(&args(&["--self-test"])), Ok(Mode::SelfTest));
    }

    #[test]
    fn parses_all_audit_json() {
        let mode = parse_args(&args(&["--all", "--audit", "--json", "out.json"]))
            .expect("all+audit+json parses");
        assert_eq!(
            mode,
            Mode::Run {
                scenarios: all_names(),
                audit: true,
                json: Some("out.json".to_string()),
                compare_baseline: None,
            }
        );
    }

    #[test]
    fn parses_repeatable_scenario_and_single_file_compare() {
        let mode = parse_args(&args(&[
            "--scenario",
            "diff_10mb",
            "--scenario",
            "coords_batch_5k",
            "--compare",
            "baseline.json",
        ]))
        .expect("repeatable scenario parses");
        assert_eq!(
            mode,
            Mode::Run {
                scenarios: vec!["diff_10mb".to_string(), "coords_batch_5k".to_string()],
                audit: false,
                json: None,
                compare_baseline: Some("baseline.json".to_string()),
            }
        );
    }

    #[test]
    fn parses_two_file_compare() {
        assert_eq!(
            parse_args(&args(&["--compare", "baseline.json", "current.json"])),
            Ok(Mode::CompareFiles {
                baseline: "baseline.json".to_string(),
                current: "current.json".to_string(),
            })
        );
    }

    #[test]
    fn replay_only_flags_imply_all() {
        let mode = parse_args(&args(&["--json", "out.json"])).expect("json alone parses");
        assert_eq!(
            mode,
            Mode::Run {
                scenarios: all_names(),
                audit: false,
                json: Some("out.json".to_string()),
                compare_baseline: None,
            }
        );
        let mode = parse_args(&args(&["--audit"])).expect("audit alone parses");
        match mode {
            Mode::Run {
                scenarios, audit, ..
            } => {
                assert_eq!(scenarios, all_names());
                assert!(audit);
            }
            other => panic!("expected Run, got {other:?}"),
        }
    }

    #[test]
    fn rejects_bad_arguments() {
        for bad in [
            vec!["--nope"],
            vec!["positional"],
            vec!["--scenario"],
            vec!["--json"],
            vec!["--compare"],
            vec!["--scenario", "no_such_scenario"],
            vec!["--self-test", "--all"],
            vec!["--compare", "a.json", "b.json", "--all"],
            vec!["--compare", "a.json", "b.json", "--json", "out.json"],
        ] {
            let parsed = parse_args(&args(&bad));
            assert!(
                parsed.is_err(),
                "expected error for {bad:?}, got {parsed:?}"
            );
        }
    }
}
