//! Deterministic timing statistics and the `schema: 1` JSON result record.
//!
//! Implements `docs/prd/100-performance.md` §3-§4:
//! - Percentiles use the nearest-rank method on the sorted samples:
//!   rank = `ceil(p / 100 * n)` (1-based, clamped to `n`).
//! - Standard deviation is the *population* stddev (the samples are the whole
//!   run, not a sample of a larger run).
//! - Outliers are samples `> 3 * median` (p50). They are counted and retained
//!   in every statistic; they are never silently dropped (PRD §3).
//! - Throughput uses MB = 10^6 bytes (PRD §3 unit rule), never MiB.

use serde::{Deserialize, Serialize};
use std::error::Error;
use std::fmt::Write as _;
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

use crate::alloc_tracker::AllocDelta;

/// JSON schema version of [`BenchRecord`].
pub const RESULT_SCHEMA: u32 = 1;

/// Method string recorded on every record unless overridden (PRD §4).
pub const DEFAULT_METHOD: &str = "docs/prd/100-performance.md#3-definitions";

/// A result is flagged as a regression when its p95 is more than this many
/// percent worse (higher) than the baseline p95.
pub const REGRESSION_THRESHOLD_PERCENT: f64 = 5.0;

/// Nearest-rank percentile on an already-sorted, non-empty slice.
/// Callers must guarantee `sorted` is sorted ascending and non-empty.
pub fn percentile_sorted_u64(sorted: &[u64], percent: f64) -> u64 {
    if sorted.is_empty() {
        return 0;
    }
    let p = percent.clamp(0.0, 100.0);
    let rank = (p / 100.0 * sorted.len() as f64).ceil() as usize;
    let idx = rank.saturating_sub(1).min(sorted.len() - 1);
    sorted[idx]
}

/// Nearest-rank percentile on an already-sorted, non-empty `f64` slice.
/// Non-finite values sort last (never panic).
pub fn percentile_sorted_f64(sorted: &[f64], percent: f64) -> f64 {
    if sorted.is_empty() {
        return 0.0;
    }
    let p = percent.clamp(0.0, 100.0);
    let rank = (p / 100.0 * sorted.len() as f64).ceil() as usize;
    let idx = rank.saturating_sub(1).min(sorted.len() - 1);
    sorted[idx]
}

/// Percentile of unsorted `u64` samples; `None` for an empty slice.
pub fn percentile_u64(samples: &[u64], percent: f64) -> Option<u64> {
    if samples.is_empty() {
        return None;
    }
    let mut sorted = samples.to_vec();
    sorted.sort_unstable();
    Some(percentile_sorted_u64(&sorted, percent))
}

/// Percentile of unsorted `f64` samples; `None` for an empty slice.
pub fn percentile_f64(samples: &[f64], percent: f64) -> Option<f64> {
    if samples.is_empty() {
        return None;
    }
    let mut sorted = samples.to_vec();
    sorted.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    Some(percentile_sorted_f64(&sorted, percent))
}

/// Bytes per second expressed in MB/s (MB = 10^6 bytes, PRD §3).
/// Returns `0.0` for non-positive or non-finite inputs.
pub fn mb_per_sec(bytes: f64, elapsed_ns: f64) -> f64 {
    if !bytes.is_finite() || !elapsed_ns.is_finite() || bytes <= 0.0 || elapsed_ns <= 0.0 {
        return 0.0;
    }
    bytes / (elapsed_ns / 1_000_000_000.0) / 1_000_000.0
}

/// Operations per second for `ops` operations taking `elapsed_ns`.
/// Returns `0.0` for non-positive or non-finite inputs.
pub fn ops_per_sec(ops: f64, elapsed_ns: f64) -> f64 {
    if !ops.is_finite() || !elapsed_ns.is_finite() || ops <= 0.0 || elapsed_ns <= 0.0 {
        return 0.0;
    }
    ops / (elapsed_ns / 1_000_000_000.0)
}

/// Summary statistics over nanosecond samples. Outliers (see module docs)
/// remain included in every field and are additionally listed in
/// `outlier_samples_ns`.
#[derive(Debug, Clone, PartialEq)]
pub struct StatsSummary {
    /// Number of samples (all samples, outliers included).
    pub count: usize,
    pub min_ns: u64,
    /// Median (nearest-rank p50).
    pub p50_ns: u64,
    pub p95_ns: u64,
    pub p99_ns: u64,
    pub max_ns: u64,
    /// Arithmetic mean in ns.
    pub mean_ns: f64,
    /// Population standard deviation in ns.
    pub stddev_ns: f64,
    /// Count of samples `> 3 * p50_ns`.
    pub outliers_3x_median: usize,
    /// The outlier samples themselves, ascending. Never dropped silently.
    pub outlier_samples_ns: Vec<u64>,
}

impl StatsSummary {
    /// Compute the summary; `None` iff `samples` is empty.
    pub fn from_samples_ns(samples: &[u64]) -> Option<Self> {
        if samples.is_empty() {
            return None;
        }
        let mut sorted = samples.to_vec();
        sorted.sort_unstable();
        let n = sorted.len();

        let p50_ns = percentile_sorted_u64(&sorted, 50.0);
        let threshold = p50_ns.saturating_mul(3);
        let outlier_samples_ns: Vec<u64> =
            sorted.iter().copied().filter(|&v| v > threshold).collect();
        let outliers_3x_median = outlier_samples_ns.len();

        let sum: u128 = sorted.iter().map(|&v| u128::from(v)).sum();
        let mean_ns = sum as f64 / n as f64;
        let variance = sorted
            .iter()
            .map(|&v| {
                let d = v as f64 - mean_ns;
                d * d
            })
            .sum::<f64>()
            / n as f64;

        Some(Self {
            count: n,
            min_ns: sorted[0],
            p50_ns,
            p95_ns: percentile_sorted_u64(&sorted, 95.0),
            p99_ns: percentile_sorted_u64(&sorted, 99.0),
            max_ns: sorted[n - 1],
            mean_ns,
            stddev_ns: variance.sqrt(),
            outliers_3x_median,
            outlier_samples_ns,
        })
    }

    /// Nearest-rank percentile of unsorted samples (convenience wrapper).
    pub fn percentile_ns(samples: &[u64], percent: f64) -> Option<u64> {
        percentile_u64(samples, percent)
    }

    /// Throughput if each operation moves `bytes_per_op` bytes, using the
    /// mean sample time. MB = 10^6 bytes.
    pub fn mb_per_sec(&self, bytes_per_op: f64) -> f64 {
        mb_per_sec(bytes_per_op, self.mean_ns)
    }

    /// Operations per second implied by the mean sample time.
    pub fn ops_per_sec(&self) -> f64 {
        ops_per_sec(1.0, self.mean_ns)
    }
}

/// Machine metadata for a [`BenchRecord`] (PRD §4 `machine` object).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MachineInfo {
    pub id: String,
    pub cpu: String,
    pub ram_gb: u64,
    pub os: String,
}

impl MachineInfo {
    /// Best-effort host identification using only `std`: on Linux the CPU
    /// model and RAM are read from `/proc/cpuinfo` / `/proc/meminfo`; every
    /// field falls back to `std::env::consts` values or `"unknown"`.
    pub fn host() -> Self {
        let mut cpu = std::env::consts::ARCH.to_string();
        let mut ram_gb = 0u64;
        if cfg!(target_os = "linux") {
            if let Ok(cpuinfo) = std::fs::read_to_string("/proc/cpuinfo") {
                for line in cpuinfo.lines() {
                    if let Some((key, value)) = line.split_once(':')
                        && key.trim() == "model name"
                        && !value.trim().is_empty()
                    {
                        cpu = value.trim().to_string();
                        break;
                    }
                }
            }
            if let Ok(meminfo) = std::fs::read_to_string("/proc/meminfo") {
                for line in meminfo.lines() {
                    if let Some(rest) = line.strip_prefix("MemTotal:") {
                        if let Some(kib) = rest
                            .split_whitespace()
                            .next()
                            .and_then(|t| t.parse::<u64>().ok())
                        {
                            ram_gb = kib / 1_048_576;
                        }
                        break;
                    }
                }
            }
        }
        let id = std::env::var("HOSTNAME")
            .or_else(|_| std::env::var("COMPUTERNAME"))
            .unwrap_or_else(|_| "unknown".to_string());
        Self {
            id,
            cpu,
            ram_gb,
            os: format!("{} {}", std::env::consts::OS, std::env::consts::ARCH),
        }
    }

    /// Explicit all-unknown machine (tests / synthetic records).
    pub fn unknown() -> Self {
        Self {
            id: "unknown".to_string(),
            cpu: "unknown".to_string(),
            ram_gb: 0,
            os: "unknown".to_string(),
        }
    }
}

pub fn load_average_1m() -> Option<f64> {
    let text = std::fs::read_to_string("/proc/loadavg").ok()?;
    text.split_whitespace().next()?.parse::<f64>().ok()
}

/// Build metadata for a [`BenchRecord`] (PRD §4 `build` object).
/// `lto` is honestly `"unknown"`: a binary cannot reliably introspect the
/// profile flags it was built with, so the harness caller should overwrite
/// this value when it knows better. `debug_assertions` is detected via
/// `cfg!`; `opt_level` comes from Cargo's `OPT_LEVEL` variable
/// re-exported by `build.rs` (`SCODE_BENCH_OPT_LEVEL`) and is
/// `"unknown"` otherwise. The two new
/// fields use `#[serde(default)]` so pre-existing baseline files
/// without them still load.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BuildInfo {
    pub profile: String,
    pub lto: String,
    pub pgo: bool,
    #[serde(default)]
    pub debug_assertions: bool,
    #[serde(default)]
    pub opt_level: String,
    pub features: Vec<String>,
}

impl BuildInfo {
    pub fn current() -> Self {
        Self {
            profile: if cfg!(debug_assertions) {
                "debug".to_string()
            } else {
                "release".to_string()
            },
            lto: "unknown".to_string(),
            pgo: false,
            debug_assertions: cfg!(debug_assertions),
            opt_level: option_env!("SCODE_BENCH_OPT_LEVEL")
                .unwrap_or("unknown")
                .to_string(),
            features: Vec::new(),
        }
    }

    pub fn unknown() -> Self {
        Self {
            profile: "unknown".to_string(),
            lto: "unknown".to_string(),
            pgo: false,
            debug_assertions: false,
            opt_level: "unknown".to_string(),
            features: Vec::new(),
        }
    }
}

/// One `schema: 1` benchmark result (PRD §4), plus `allocs_per_op` /
/// `bytes_per_op` measured over the scenario's operations.
/// `samples`, `p50`, `p95`, `p99` are all expressed in `unit`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BenchRecord {
    pub schema: u32,
    pub commit: String,
    /// ISO date `YYYY-MM-DD` (UTC).
    pub date: String,
    pub machine: MachineInfo,
    pub build: BuildInfo,
    #[serde(default)]
    pub load_avg_1m: Option<f64>,
    pub scenario: String,
    pub metric: String,
    pub fixture: String,
    pub unit: String,
    /// Raw samples in `unit`, in measurement order (outliers included).
    pub samples: Vec<f64>,
    pub p50: f64,
    pub p95: f64,
    pub p99: f64,
    /// Mean allocations per operation, `0.0` when unmeasured.
    pub allocs_per_op: f64,
    /// Mean bytes allocated per operation, `0.0` when unmeasured.
    pub bytes_per_op: f64,
    #[serde(default)]
    pub full_text_bytes_per_rev: f64,
    #[serde(default)]
    pub flatten_count_per_rev: f64,
    #[serde(default)]
    pub cpu_ms_per_1000_edits: f64,
    #[serde(default)]
    pub peak_rss_bytes: u64,
    pub method: String,
}

impl BenchRecord {
    /// Record with samples already expressed in `unit`; percentiles are
    /// computed from the samples (nearest-rank, see module docs).
    pub fn new(
        commit: impl Into<String>,
        scenario: impl Into<String>,
        metric: impl Into<String>,
        fixture: impl Into<String>,
        unit: impl Into<String>,
        samples: Vec<f64>,
    ) -> Self {
        let p50 = percentile_f64(&samples, 50.0).unwrap_or(0.0);
        let p95 = percentile_f64(&samples, 95.0).unwrap_or(0.0);
        let p99 = percentile_f64(&samples, 99.0).unwrap_or(0.0);
        Self {
            schema: RESULT_SCHEMA,
            commit: commit.into(),
            date: today_utc(),
            machine: MachineInfo::host(),
            build: BuildInfo::current(),
            load_avg_1m: None,
            scenario: scenario.into(),
            metric: metric.into(),
            fixture: fixture.into(),
            unit: unit.into(),
            samples,
            p50,
            p95,
            p99,
            allocs_per_op: 0.0,
            bytes_per_op: 0.0,
            full_text_bytes_per_rev: 0.0,
            flatten_count_per_rev: 0.0,
            cpu_ms_per_1000_edits: 0.0,
            peak_rss_bytes: 0,
            method: DEFAULT_METHOD.to_string(),
        }
    }

    /// Record from nanosecond samples, converting to `unit`
    /// (`"ns"`, `"us"`/`"µs"`, `"ms"` or `"s"`; anything else is treated as ns).
    pub fn from_ns_samples(
        commit: impl Into<String>,
        scenario: impl Into<String>,
        metric: impl Into<String>,
        fixture: impl Into<String>,
        unit: impl Into<String>,
        samples_ns: &[u64],
    ) -> Self {
        let unit = unit.into();
        let divisor = match unit.as_str() {
            "us" | "µs" => 1_000.0,
            "ms" => 1_000_000.0,
            "s" => 1_000_000_000.0,
            _ => 1.0,
        };
        let samples: Vec<f64> = samples_ns.iter().map(|&v| v as f64 / divisor).collect();
        Self::new(commit, scenario, metric, fixture, unit, samples)
    }

    /// Set per-operation allocation figures directly.
    pub fn with_allocs_per_op(mut self, allocs_per_op: f64, bytes_per_op: f64) -> Self {
        self.allocs_per_op = allocs_per_op;
        self.bytes_per_op = bytes_per_op;
        self
    }

    /// Fill `allocs_per_op` / `bytes_per_op` from an allocator delta measured
    /// over `ops` operations (`0.0` when `ops == 0`).
    pub fn set_alloc_delta(&mut self, delta: &AllocDelta, ops: usize) {
        self.allocs_per_op = delta.allocs_per_op(ops);
        self.bytes_per_op = delta.bytes_per_op(ops);
    }

    /// Pretty JSON (`schema: 1` shape, PRD §4).
    pub fn to_json_pretty(&self) -> Result<String, serde_json::Error> {
        serde_json::to_string_pretty(self)
    }

    /// Parse a record from JSON text.
    pub fn from_json_str(text: &str) -> Result<Self, serde_json::Error> {
        serde_json::from_str(text)
    }

    /// Write this record as pretty JSON to `path`.
    pub fn write_json<P: AsRef<Path>>(&self, path: P) -> Result<(), Box<dyn Error>> {
        std::fs::write(path, self.to_json_pretty()?)?;
        Ok(())
    }
}

/// Format unix seconds (UTC) as `YYYY-MM-DD` (civil-from-days algorithm).
pub fn date_from_unix_seconds(secs: i64) -> String {
    let days = secs.div_euclid(86_400);
    // Howard Hinnant's civil_from_days, days since 1970-01-01 shifted to
    // the 0000-03-01-based civil epoch.
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097) as u64; // [0, 146096]
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365; // [0, 399]
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100); // [0, 365]
    let mp = (5 * doy + 2) / 153; // [0, 11]
    let d = doy - (153 * mp + 2) / 5 + 1; // [1, 31]
    let m = if mp < 10 { mp + 3 } else { mp - 9 }; // [1, 12]
    let year = if m <= 2 { y + 1 } else { y };
    format!("{year:04}-{m:02}-{d:02}")
}

/// Today's date (UTC) as `YYYY-MM-DD`; `1970-01-01` if the clock is before
/// the epoch.
pub fn today_utc() -> String {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    date_from_unix_seconds(secs)
}

/// Load bench records from a JSON file: either a single [`BenchRecord`]
/// object (the PRD §4 per-run shape) or an array of them.
pub fn load_records<P: AsRef<Path>>(path: P) -> Result<Vec<BenchRecord>, Box<dyn Error>> {
    let text = std::fs::read_to_string(path)?;
    let trimmed = text.trim();
    if trimmed.starts_with('[') {
        Ok(serde_json::from_str(trimmed)?)
    } else {
        Ok(vec![serde_json::from_str(trimmed)?])
    }
}

/// Load a saved baseline file (see [`load_records`] for the accepted shapes).
pub fn load_baseline_records<P: AsRef<Path>>(path: P) -> Result<Vec<BenchRecord>, Box<dyn Error>> {
    load_records(path)
}

/// Classification of one current-vs-baseline comparison row.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ComparisonStatus {
    /// p95 improved by more than the threshold.
    Improved,
    /// p95 within +/- threshold of baseline.
    Unchanged,
    /// p95 regressed (worse) by more than [`REGRESSION_THRESHOLD_PERCENT`].
    Regressed,
    /// Present in current run, absent from baseline.
    New,
    /// Present in baseline, absent from current run.
    Missing,
}

impl ComparisonStatus {
    /// Uppercase table flag for this status.
    pub fn flag(&self) -> &'static str {
        match self {
            ComparisonStatus::Improved => "IMPROVED",
            ComparisonStatus::Unchanged => "OK",
            ComparisonStatus::Regressed => "REGRESSION",
            ComparisonStatus::New => "NEW",
            ComparisonStatus::Missing => "MISSING",
        }
    }
}

/// One row of a current-vs-baseline comparison. Deltas and speedup are
/// computed on p95 (the PRD gate percentile). Speedup is
/// `baseline_p95 / current_p95`, so values above `1.0` mean faster.
#[derive(Debug, Clone, PartialEq)]
pub struct ComparisonRow {
    pub scenario: String,
    pub metric: String,
    pub fixture: String,
    pub unit: String,
    pub baseline_p95: Option<f64>,
    pub current_p95: Option<f64>,
    /// `(current - baseline) / baseline * 100`; `None` for NEW/MISSING rows.
    pub delta_percent: Option<f64>,
    /// `baseline / current`; `None` for NEW/MISSING rows.
    pub speedup: Option<f64>,
    pub status: ComparisonStatus,
}

impl ComparisonRow {
    pub fn is_regression(&self) -> bool {
        self.status == ComparisonStatus::Regressed
    }

    pub fn flag(&self) -> &'static str {
        self.status.flag()
    }
}

fn comparison_key(r: &BenchRecord) -> (String, String, String, String) {
    (
        r.scenario.clone(),
        r.metric.clone(),
        r.fixture.clone(),
        r.unit.clone(),
    )
}

/// Compare `current` records against `baseline` records, matched on
/// `(scenario, metric, fixture, unit)`. Rows follow current-run order;
/// baseline-only records are appended as `Missing` rows. A p95 regression
/// greater than [`REGRESSION_THRESHOLD_PERCENT`] percent is `Regressed`.
pub fn compare_records(baseline: &[BenchRecord], current: &[BenchRecord]) -> Vec<ComparisonRow> {
    use std::collections::BTreeMap;
    let baseline_by_key: BTreeMap<(String, String, String, String), &BenchRecord> =
        baseline.iter().map(|r| (comparison_key(r), r)).collect();

    let mut rows = Vec::with_capacity(current.len() + baseline.len());
    let mut seen_in_current: Vec<(String, String, String, String)> = Vec::new();

    for cur in current {
        let key = comparison_key(cur);
        seen_in_current.push(key.clone());
        let (scenario, metric, fixture, unit) = key;
        match baseline_by_key.get(&(
            scenario.clone(),
            metric.clone(),
            fixture.clone(),
            unit.clone(),
        )) {
            Some(base) => {
                let b = base.p95;
                let c = cur.p95;
                let (delta_percent, speedup, status) = if b == 0.0 && c == 0.0 {
                    (0.0, f64::INFINITY, ComparisonStatus::Unchanged)
                } else if b == 0.0 {
                    (f64::INFINITY, 0.0, ComparisonStatus::Regressed)
                } else {
                    let delta = (c - b) / b * 100.0;
                    let speedup = b / c;
                    let status = if delta > REGRESSION_THRESHOLD_PERCENT {
                        ComparisonStatus::Regressed
                    } else if delta < -REGRESSION_THRESHOLD_PERCENT {
                        ComparisonStatus::Improved
                    } else {
                        ComparisonStatus::Unchanged
                    };
                    (delta, speedup, status)
                };
                rows.push(ComparisonRow {
                    scenario,
                    metric,
                    fixture,
                    unit,
                    baseline_p95: Some(b),
                    current_p95: Some(c),
                    delta_percent: Some(delta_percent),
                    speedup: Some(speedup),
                    status,
                });
            }
            None => rows.push(ComparisonRow {
                scenario,
                metric,
                fixture,
                unit,
                baseline_p95: None,
                current_p95: Some(cur.p95),
                delta_percent: None,
                speedup: None,
                status: ComparisonStatus::New,
            }),
        }
    }

    for base in baseline {
        let key = comparison_key(base);
        if !seen_in_current.contains(&key) {
            let (scenario, metric, fixture, unit) = key;
            rows.push(ComparisonRow {
                scenario,
                metric,
                fixture,
                unit,
                baseline_p95: Some(base.p95),
                current_p95: None,
                delta_percent: None,
                speedup: None,
                status: ComparisonStatus::Missing,
            });
        }
    }
    rows
}

fn fmt_opt_f64(v: Option<f64>) -> String {
    match v {
        Some(x) if x.is_infinite() => {
            if x > 0.0 {
                "inf".to_string()
            } else {
                "-inf".to_string()
            }
        }
        Some(x) => format!("{x:.2}"),
        None => "-".to_string(),
    }
}

fn fmt_delta(v: Option<f64>) -> String {
    match v {
        Some(x) if x.is_infinite() => {
            if x > 0.0 {
                "+inf%".to_string()
            } else {
                "-inf%".to_string()
            }
        }
        Some(x) => format!("{x:+.2}%"),
        None => "-".to_string(),
    }
}

fn fmt_speedup(v: Option<f64>) -> String {
    match v {
        Some(x) if x.is_infinite() => "inf x".to_string(),
        Some(x) => format!("{x:.2}x"),
        None => "-".to_string(),
    }
}

/// Render comparison rows as a plain-text table. Delta percent and speedup
/// are exact quotients of the two p95 values, printed to two decimals;
/// regressions over 5% are flagged `REGRESSION`.
pub fn format_comparison_table(rows: &[ComparisonRow]) -> String {
    let mut out = String::new();
    let _ = writeln!(
        out,
        "{:<24} {:<24} {:<14} {:>12} {:>12} {:>9} {:>9}  Flag",
        "Scenario", "Metric", "Fixture", "Baseline p95", "Current p95", "Delta%", "Speedup"
    );
    let _ = writeln!(
        out,
        "{:-<24} {:-<24} {:-<14} {:->12} {:->12} {:->9} {:->9}  {:-<10}",
        "", "", "", "", "", "", "", ""
    );
    if rows.is_empty() {
        let _ = writeln!(out, "(no records)");
        return out;
    }
    for row in rows {
        let _ = writeln!(
            out,
            "{:<24} {:<24} {:<14} {:>12} {:>12} {:>9} {:>9}  {}",
            row.scenario,
            row.metric,
            row.fixture,
            fmt_opt_f64(row.baseline_p95),
            fmt_opt_f64(row.current_p95),
            fmt_delta(row.delta_percent),
            fmt_speedup(row.speedup),
            row.flag()
        );
    }
    out
}

/// Print a comparison table to stdout.
pub fn print_comparison_table(rows: &[ComparisonRow]) {
    print!("{}", format_comparison_table(rows));
}

/// Convenience: formatted comparison of `current` against `baseline`.
pub fn comparison_table(current: &[BenchRecord], baseline: &[BenchRecord]) -> String {
    format_comparison_table(&compare_records(baseline, current))
}

/// Convenience: print `current` vs `baseline` directly.
pub fn print_comparison(current: &[BenchRecord], baseline: &[BenchRecord]) {
    print_comparison_table(&compare_records(baseline, current));
}

#[cfg(test)]
mod tests {
    use super::*;

    fn record(scenario: &str, p95: f64) -> BenchRecord {
        let mut r = BenchRecord::new(
            "test-commit",
            scenario,
            "keystroke_to_paint_ms",
            "10k-rust",
            "ms",
            vec![p95],
        );
        r.p95 = p95;
        r.machine = MachineInfo::unknown();
        r.build = BuildInfo::unknown();
        r.date = "2026-12-14".to_string();
        r
    }

    #[test]
    fn percentiles_nearest_rank() {
        let samples: Vec<u64> = (1..=100).collect();
        assert_eq!(percentile_u64(&samples, 50.0), Some(50));
        assert_eq!(percentile_u64(&samples, 95.0), Some(95));
        assert_eq!(percentile_u64(&samples, 99.0), Some(99));
        assert_eq!(percentile_u64(&[10, 20, 30], 50.0), Some(20));
        assert_eq!(percentile_u64(&[10, 20, 30], 95.0), Some(30));
        assert_eq!(percentile_u64(&[42], 99.0), Some(42));
        assert_eq!(percentile_u64(&[], 50.0), None);
        // Unsorted input is handled.
        assert_eq!(StatsSummary::percentile_ns(&[30, 10, 20], 50.0), Some(20));
    }

    #[test]
    fn summary_stats_and_outliers_retained() {
        let s = StatsSummary::from_samples_ns(&(1..=100u64).collect::<Vec<_>>()).unwrap();
        assert_eq!(s.count, 100);
        assert_eq!(s.min_ns, 1);
        assert_eq!(s.p50_ns, 50);
        assert_eq!(s.p95_ns, 95);
        assert_eq!(s.p99_ns, 99);
        assert_eq!(s.max_ns, 100);
        assert!((s.mean_ns - 50.5).abs() < 1e-9);
        assert!(s.stddev_ns > 28.0 && s.stddev_ns < 30.0, "{}", s.stddev_ns);
        assert_eq!(s.outliers_3x_median, 0);

        // One huge sample: counted as outlier, NOT dropped from any stat.
        let mut samples = vec![10u64; 30];
        samples.push(1_000);
        let s = StatsSummary::from_samples_ns(&samples).unwrap();
        assert_eq!(s.count, 31);
        assert_eq!(s.p50_ns, 10);
        assert_eq!(s.max_ns, 1_000);
        assert_eq!(s.outliers_3x_median, 1);
        assert_eq!(s.outlier_samples_ns, vec![1_000]);

        let constant = StatsSummary::from_samples_ns(&[100, 100, 100]).unwrap();
        assert_eq!(constant.stddev_ns, 0.0);
        assert_eq!(constant.p50_ns, 100);

        let pair = StatsSummary::from_samples_ns(&[0, 10]).unwrap();
        assert!((pair.stddev_ns - 5.0).abs() < 1e-9, "population stddev");
        assert_eq!(
            pair.outliers_3x_median, 1,
            "median 0 -> any positive is > 3*0"
        );

        assert!(StatsSummary::from_samples_ns(&[]).is_none());
    }

    #[test]
    fn throughput_helpers() {
        assert_eq!(mb_per_sec(1_000_000.0, 1_000_000_000.0), 1.0);
        assert_eq!(mb_per_sec(500_000.0, 500_000_000.0), 1.0);
        assert_eq!(ops_per_sec(2.0, 1_000_000_000.0), 2.0);
        assert_eq!(ops_per_sec(1.0, 0.0), 0.0);
        assert_eq!(mb_per_sec(0.0, 1_000.0), 0.0);
        let s = StatsSummary::from_samples_ns(&[1_000_000_000]).unwrap();
        assert_eq!(s.ops_per_sec(), 1.0);
        assert_eq!(s.mb_per_sec(1_000_000.0), 1.0);
    }

    #[test]
    fn bench_record_json_round_trip_and_schema() {
        let mut r = BenchRecord::from_ns_samples(
            "abc123",
            "keystroke_10k",
            "keystroke_to_paint_ms",
            "10k-rust",
            "ms",
            &[12_000_000, 12_100_000, 12_400_000],
        )
        .with_allocs_per_op(3.0, 512.0);
        r.machine = MachineInfo::unknown();
        r.build = BuildInfo::unknown();
        r.date = "2026-12-14".to_string();
        assert_eq!(r.schema, 1);
        assert!((r.p50 - 12.1).abs() < 1e-9, "{}", r.p50);

        let json = r.to_json_pretty().unwrap();
        for needle in [
            "\"schema\": 1",
            "\"commit\": \"abc123\"",
            "\"scenario\": \"keystroke_10k\"",
            "\"allocs_per_op\": 3.0",
            "\"bytes_per_op\": 512.0",
            "\"method\": \"docs/prd/100-performance.md#3-definitions\"",
        ] {
            assert!(json.contains(needle), "missing {needle} in:\n{json}");
        }
        let back = BenchRecord::from_json_str(&json).unwrap();
        assert_eq!(back, r);
    }

    #[test]
    fn bench_record_alloc_delta_and_empty_samples() {
        let start = crate::alloc_tracker::AllocSnapshot {
            alloc_count: 10,
            bytes_allocated: 1_000,
            ..Default::default()
        };
        let end = crate::alloc_tracker::AllocSnapshot {
            alloc_count: 30,
            bytes_allocated: 5_000,
            ..Default::default()
        };
        let delta = crate::alloc_tracker::AllocDelta::between(start, end);
        let mut r = BenchRecord::new("c", "s", "m", "f", "ms", vec![]);
        assert_eq!(r.p50, 0.0);
        r.set_alloc_delta(&delta, 10);
        assert_eq!(r.allocs_per_op, 2.0);
        assert_eq!(r.bytes_per_op, 400.0);
        r.set_alloc_delta(&delta, 0);
        assert_eq!(r.allocs_per_op, 0.0);
    }

    #[test]
    fn date_conversion() {
        assert_eq!(date_from_unix_seconds(0), "1970-01-01");
        assert_eq!(date_from_unix_seconds(86_400), "1970-01-02");
        assert_eq!(date_from_unix_seconds(951_782_400), "2000-02-29");
        assert_eq!(date_from_unix_seconds(1_704_067_200), "2024-01-01");
        assert_eq!(today_utc().len(), 10);
    }

    #[test]
    fn host_info_is_populated() {
        let m = MachineInfo::host();
        assert!(!m.cpu.is_empty());
        assert!(!m.os.is_empty());
        let b = BuildInfo::current();
        assert!(b.profile == "debug" || b.profile == "release");
        assert!(!b.pgo);
    }

    #[test]
    fn comparison_flags_regression_and_speedup() {
        let baseline = vec![
            record("keystroke_10k", 10.0),
            record("scroll_10k", 8.0),
            record("gone", 5.0),
        ];
        let current = vec![
            record("keystroke_10k", 11.0), // +10% -> REGRESSION, speedup 0.91x
            record("scroll_10k", 7.0),     // -12.5% -> IMPROVED
            record("brand_new", 1.0),      // NEW
        ];
        let rows = compare_records(&baseline, &current);
        assert_eq!(rows.len(), 4);
        let k = &rows[0];
        assert!(k.is_regression());
        assert_eq!(k.flag(), "REGRESSION");
        assert!((k.delta_percent.unwrap() - 10.0).abs() < 1e-9);
        assert!((k.speedup.unwrap() - 10.0 / 11.0).abs() < 1e-12);
        assert_eq!(rows[1].status, ComparisonStatus::Improved);
        assert_eq!(rows[2].status, ComparisonStatus::New);
        assert_eq!(rows[3].status, ComparisonStatus::Missing);

        let table = format_comparison_table(&rows);
        assert!(table.contains("REGRESSION"), "{table}");
        assert!(table.contains("+10.00%"), "{table}");
        assert!(table.contains("0.91x"), "{table}");
        assert!(table.contains("IMPROVED"), "{table}");
        assert!(table.contains("MISSING"), "{table}");

        // The current-first convenience wrapper produces the same table.
        assert_eq!(comparison_table(&current, &baseline), table);
        assert!(format_comparison_table(&[]).contains("(no records)"));
    }

    #[test]
    fn comparison_threshold_boundary() {
        let baseline = vec![record("s", 100.0)];
        let at_threshold = vec![record("s", 105.0)]; // exactly +5% -> not > 5%
        let rows = compare_records(&baseline, &at_threshold);
        assert_eq!(rows[0].status, ComparisonStatus::Unchanged);
        let just_over = vec![record("s", 105.01)];
        let rows = compare_records(&baseline, &just_over);
        assert_eq!(rows[0].status, ComparisonStatus::Regressed);
    }

    #[test]
    fn load_records_accepts_single_and_array() {
        let single = record("one", 1.0);
        let array = vec![record("a", 1.0), record("b", 2.0)];
        let dir =
            std::env::temp_dir().join(format!("scode-bench-stats-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let single_path = dir.join("single.json");
        let array_path = dir.join("array.json");
        single.write_json(&single_path).unwrap();
        std::fs::write(&array_path, serde_json::to_string_pretty(&array).unwrap()).unwrap();

        let loaded_single = load_baseline_records(&single_path).unwrap();
        assert_eq!(loaded_single, vec![single]);
        let loaded_array = load_records(&array_path).unwrap();
        assert_eq!(loaded_array.len(), 2);
        assert_eq!(loaded_array[1].scenario, "b");

        let _ = std::fs::remove_file(&single_path);
        let _ = std::fs::remove_file(&array_path);
        let _ = std::fs::remove_dir(&dir);
    }
}
