//! Self-audit of scenario records against the PRD performance budgets.
//!
//! Budgets applied here (PRD 100 section 2 gates are p95-based):
//! - diff at 256 KiB: p95 at most 5 ms (`tasks/M1.md` M1-03).
//! - diff at 10 MiB: p95 at most 5 ms (`docs/prd/040-editor-substrate.md`
//!   section 8).
//! - observe to mirror delta on the 10k-line fixture: p95 at most 2 ms
//!   (`docs/prd/030-architecture.md` section 5). That PRD budget is
//!   stated for files up to 256 KiB, where large files defer mirroring
//!   to idle; this harness applies it to the 10k-line scenario only as
//!   a v0 gate and leaves the 1 MiB / 10 MiB typing scenarios without
//!   a budget (`NoBudget`) for the same deferred-to-idle reason. A
//!   failure here therefore means "slower than the v0 gate", not by
//!   itself a PRD budget violation for the large fixtures.
//! - W6 core budgets (one audit row per PRD budget for the syntax /
//!   index / workspace / LSP cores): initial highlight 30 ms
//!   (050 section 8), 1-char reparse 8 ms, pack registration 5 ms,
//!   warm index open 2000 ms (090 section 13), quick open 50 ms
//!   (100 section 2), workspace save 20 ms (090 section 13),
//!   encoding detect 2 ms, LSP client overhead 5 ms (060 section 9),
//!   LSP diagnostics 5k 20 ms.
//! - One-time costs are judged on p50 (the measurement rule for a cost the
//!   UI prewarms off the keystroke path): the W70 typing rows and the
//!   one-time lazy highlights compile (`syntax_first_highlight_cold`, 25 ms
//!   p50; its p95 is page-fault jitter of the query allocation).
//! - Every other scenario/metric pair has no PRD p95 budget yet and is
//!   reported as `NoBudget`.

use crate::stats::BenchRecord;
use std::fmt::Write as _;

/// Verdict of one record against its p95 budget.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verdict {
    /// p95 is at or under the budget.
    Pass,
    /// p95 is over the budget.
    Fail,
    /// No p95 budget applies to this scenario/metric pair.
    NoBudget,
}

impl Verdict {
    /// Uppercase table flag for this verdict.
    pub fn flag(&self) -> &'static str {
        match self {
            Verdict::Pass => "PASS",
            Verdict::Fail => "FAIL",
            Verdict::NoBudget => "NO-BUDGET",
        }
    }
}

impl std::fmt::Display for Verdict {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.flag())
    }
}

/// One audited record: its p50/p95/p99, the p95 or p50 budget
/// that applies (if any), and the resulting verdict. All times are
/// in milliseconds (records in a non-ms unit have no budget here).
#[derive(Debug, Clone, PartialEq)]
pub struct AuditRow {
    pub scenario: String,
    pub fixture: String,
    pub metric: String,
    pub load_avg_1m: Option<f64>,
    pub p50: f64,
    pub min: f64,
    pub p95: f64,
    pub p99: f64,
    pub budget_p50: Option<f64>,
    pub budget_p95: Option<f64>,
    pub verdict: Verdict,
    pub full_text_bytes_per_rev: Option<f64>,
    pub method: String,
    pub note: String,
}

/// The p95 budget (ms) applying to a record, if any. Matching is on
/// `(scenario, metric)`; non-ms records never match.
pub fn budget_p95_for(record: &BenchRecord) -> Option<f64> {
    if record.unit != "ms" {
        return None;
    }
    match (record.scenario.as_str(), record.metric.as_str()) {
        ("diff_256kb_scattered", "diff_ms") => Some(5.0),
        ("diff_10mb", "diff_ms") => Some(5.0),
        ("observe_typing_10k_lines", "observe_to_delta_ms") => Some(2.0),
        ("syntax_initial_highlight_1k", "highlight_ms") => Some(30.0),
        ("syntax_reparse_1char_1k", "reparse_ms") => Some(8.0),
        ("syntax_register_pack", "register_ms") => Some(5.0),
        ("find_next_10mb_literal", "find_ms") => Some(30.0),
        ("find_next_10mb_regex", "find_ms") => Some(30.0),
        ("index_100k_warm", "index_ms") => Some(2000.0),
        ("quick_open_100k", "quick_open_ms") => Some(50.0),
        ("workspace_save_1mb", "save_ms") => Some(20.0),
        ("workspace_detect_encoding_1mb", "detect_ms") => Some(2.0),
        ("lsp_client_overhead", "overhead_ms") => Some(5.0),
        ("lsp_diagnostics_5k", "diagnostics_ms") => Some(20.0),
        ("list_dir_flat_100k_root", "list_dir_ms") => Some(100.0),
        ("list_dir_flat_100k_root_warm", "list_dir_ms") => Some(20.0),
        ("classify_sparse_400mb", "classify_ms") => Some(0.2),
        _ => None,
    }
}

pub fn budget_p50_for(record: &BenchRecord) -> Option<f64> {
    if record.unit != "ms" {
        return None;
    }
    match (record.scenario.as_str(), record.metric.as_str()) {
        ("syntax_typing_error_doc_1k", "reparse_ms") => Some(2.0),
        ("syntax_typing_error_doc_10k", "reparse_ms") => Some(3.0),
        ("syntax_typing_error_doc_50k", "reparse_ms") => Some(5.0),
        ("syntax_first_highlight_cold", "first_highlight_ms") => Some(25.0),
        _ => None,
    }
}

/// Pure verdict logic: at-or-under budget passes, over budget fails,
/// no budget is `NoBudget`.
pub fn verdict_for(p95: f64, budget_p95: Option<f64>) -> Verdict {
    match budget_p95 {
        None => Verdict::NoBudget,
        Some(budget) if p95 <= budget => Verdict::Pass,
        Some(_) => Verdict::Fail,
    }
}

pub const ADR0013_SHARED_DOC_FULL_TEXT_BYTES_PER_REV: f64 = 0.0;

/// Audit one record.
pub fn audit_record(record: &BenchRecord) -> AuditRow {
    let budget_p95 = budget_p95_for(record);
    let budget_p50 = budget_p50_for(record);
    let is_replay = record.scenario.starts_with("typing_replay");
    let is_oracle = record.metric == "memcpy_oracle_ms";
    let (full_text_bytes_per_rev, note) = if is_replay && is_oracle {
        (None, "oracle: memcpy of doc, not a revision".to_string())
    } else if is_replay {
        (
            Some(record.full_text_bytes_per_rev),
            format!(
                "ADR-0013 shared-doc reference: {} B/rev",
                ADR0013_SHARED_DOC_FULL_TEXT_BYTES_PER_REV as u64
            ),
        )
    } else if record.scenario == "list_dir_flat_100k_root" {
        (
            None,
            "PRD 090 §13: Open folder -> first explorer rows <= 100 ms cold (flat-100k shape, owner #43)".to_string(),
        )
    } else if record.scenario == "list_dir_flat_100k_root_warm" {
        (
            None,
            "W69-03: warm index first page <= 20 ms p50 (flat-100k shape)".to_string(),
        )
    } else if record.scenario == "classify_sparse_400mb" {
        (
            None,
            "W90 / ARCHITECTURE-EXTENSIONS §7.1 Flow A step 2: classify < 0.2 ms on a 400 MiB sparse file".to_string(),
        )
    } else if record.scenario == "syntax_reparse_1char_1k" {
        (
            None,
            "W70: error-free-result comment-line edits; PRD 050 §8 <= 8 ms p95".to_string(),
        )
    } else if let Some(budget) = budget_p50 {
        (
            None,
            format!("W70: sequential error-doc typing p50 budget <= {budget:.0} ms"),
        )
    } else {
        (None, String::new())
    };
    let min = record.samples.iter().copied().fold(f64::INFINITY, f64::min);
    let min = if min.is_finite() { min } else { record.p50 };
    let verdict = if let Some(budget) = budget_p50 {
        verdict_for(record.p50, Some(budget))
    } else {
        verdict_for(record.p95, budget_p95)
    };
    AuditRow {
        scenario: record.scenario.clone(),
        fixture: record.fixture.clone(),
        metric: record.metric.clone(),
        load_avg_1m: record.load_avg_1m,
        p50: record.p50,
        min,
        p95: record.p95,
        p99: record.p99,
        budget_p50,
        budget_p95,
        verdict,
        full_text_bytes_per_rev,
        method: record.method.clone(),
        note,
    }
}

/// Audit every record, preserving input order.
pub fn audit_records(records: &[BenchRecord]) -> Vec<AuditRow> {
    records.iter().map(audit_record).collect()
}

/// True when any row failed its budget.
pub fn has_failures(rows: &[AuditRow]) -> bool {
    rows.iter().any(|row| row.verdict == Verdict::Fail)
}

fn single_line(text: &str) -> String {
    text.replace(['\n', '\r', '\t'], " ")
}

/// Render the audit table as plain text, one line per record with the
/// method, fixture, load, p50/min/p95, budget and verdict. Times are
/// milliseconds printed to four decimal places; missing values print as "-".
pub fn format_audit_table(rows: &[AuditRow]) -> String {
    let mut out = String::new();
    let _ = writeln!(
        out,
        "{:<30} {:<20} {:<34} {:>6} {:>10} {:>10} {:>10} {:>10} {:>8} {:>16}  {:<9}  {:<}  {:<}",
        "Scenario",
        "Metric",
        "Fixture",
        "Load",
        "p50",
        "min",
        "p95",
        "p99",
        "Budget",
        "full_text_B/rev",
        "Verdict",
        "Method",
        "Note"
    );
    let _ = writeln!(
        out,
        "{:-<30} {:-<20} {:-<34} {:->6} {:->10} {:->10} {:->10} {:->10} {:->8} {:->16}  {:-<9}  {:-<}  {:-<}",
        "", "", "", "", "", "", "", "", "", "", "", "", ""
    );
    if rows.is_empty() {
        let _ = writeln!(out, "(no records)");
        return out;
    }
    for row in rows {
        let load = match row.load_avg_1m {
            Some(value) => format!("{value:.2}"),
            None => "-".to_string(),
        };
        let budget = match (row.budget_p50, row.budget_p95) {
            (Some(budget), _) => format!("{budget:.2} p50"),
            (None, Some(budget)) => format!("{budget:.2}"),
            (None, None) => "-".to_string(),
        };
        let full_text = match row.full_text_bytes_per_rev {
            Some(value) => format!("{value:.0}"),
            None => "-".to_string(),
        };
        let note = if row.note.is_empty() {
            "-".to_string()
        } else {
            single_line(&row.note)
        };
        let method = single_line(&row.method);
        let _ = writeln!(
            out,
            "{:<30} {:<20} {:<34} {:>6} {:>10.4} {:>10.4} {:>10.4} {:>10.4} {:>8} {:>16}  {:<9}  {}  {}",
            row.scenario,
            row.metric,
            row.fixture,
            load,
            row.p50,
            row.min,
            row.p95,
            row.p99,
            budget,
            full_text,
            row.verdict.flag(),
            method,
            note
        );
    }
    out
}

/// Print the audit table to stdout.
pub fn print_audit_table(rows: &[AuditRow]) {
    print!("{}", format_audit_table(rows));
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::stats::{BuildInfo, MachineInfo};

    fn record(scenario: &str, metric: &str, p95: f64) -> BenchRecord {
        record_unit(scenario, metric, "ms", p95)
    }

    fn record_unit(scenario: &str, metric: &str, unit: &str, p95: f64) -> BenchRecord {
        let mut r = BenchRecord::new(
            "test-commit",
            scenario,
            metric,
            "test-fixture",
            unit,
            vec![p95],
        );
        r.p95 = p95;
        r.machine = MachineInfo::unknown();
        r.build = BuildInfo::unknown();
        r
    }

    #[test]
    fn verdict_logic_pass_fail_and_boundary() {
        assert_eq!(verdict_for(4.9, Some(5.0)), Verdict::Pass);
        assert_eq!(verdict_for(5.0, Some(5.0)), Verdict::Pass);
        assert_eq!(verdict_for(5.1, Some(5.0)), Verdict::Fail);
        assert_eq!(verdict_for(0.0, Some(5.0)), Verdict::Pass);
        assert_eq!(verdict_for(999.0, None), Verdict::NoBudget);
    }

    #[test]
    fn diff_budgets_pass_and_fail() {
        let pass = audit_record(&record("diff_256kb_scattered", "diff_ms", 4.9));
        assert_eq!(pass.budget_p95, Some(5.0));
        assert_eq!(pass.verdict, Verdict::Pass);

        let fail = audit_record(&record("diff_256kb_scattered", "diff_ms", 5.1));
        assert_eq!(fail.budget_p95, Some(5.0));
        assert_eq!(fail.verdict, Verdict::Fail);

        let pass10 = audit_record(&record("diff_10mb", "diff_ms", 5.0));
        assert_eq!(pass10.budget_p95, Some(5.0));
        assert_eq!(pass10.verdict, Verdict::Pass);

        let fail10 = audit_record(&record("diff_10mb", "diff_ms", 9.0));
        assert_eq!(fail10.verdict, Verdict::Fail);
    }

    #[test]
    fn observe_budget_applies_only_to_10k_scenario() {
        let pass = audit_record(&record(
            "observe_typing_10k_lines",
            "observe_to_delta_ms",
            1.0,
        ));
        assert_eq!(pass.budget_p95, Some(2.0));
        assert_eq!(pass.verdict, Verdict::Pass);

        let fail = audit_record(&record(
            "observe_typing_10k_lines",
            "observe_to_delta_ms",
            2.1,
        ));
        assert_eq!(fail.budget_p95, Some(2.0));
        assert_eq!(fail.verdict, Verdict::Fail);

        // Large-file typing is deferred to idle per PRD 030 section 5.
        let large = audit_record(&record("observe_typing_large", "observe_to_delta_ms", 9.0));
        assert_eq!(large.budget_p95, None);
        assert_eq!(large.verdict, Verdict::NoBudget);
    }

    #[test]
    fn w6_core_budgets_pass_at_budget_and_fail_above() {
        for (scenario, metric, budget) in [
            ("syntax_initial_highlight_1k", "highlight_ms", 30.0),
            ("syntax_reparse_1char_1k", "reparse_ms", 8.0),
            ("syntax_register_pack", "register_ms", 5.0),
            ("find_next_10mb_literal", "find_ms", 30.0),
            ("find_next_10mb_regex", "find_ms", 30.0),
            ("index_100k_warm", "index_ms", 2000.0),
            ("quick_open_100k", "quick_open_ms", 50.0),
            ("workspace_save_1mb", "save_ms", 20.0),
            ("workspace_detect_encoding_1mb", "detect_ms", 2.0),
            ("lsp_client_overhead", "overhead_ms", 5.0),
            ("lsp_diagnostics_5k", "diagnostics_ms", 20.0),
            ("list_dir_flat_100k_root", "list_dir_ms", 100.0),
            ("list_dir_flat_100k_root_warm", "list_dir_ms", 20.0),
            ("classify_sparse_400mb", "classify_ms", 0.2),
        ] {
            let pass = audit_record(&record(scenario, metric, budget));
            assert_eq!(pass.budget_p95, Some(budget), "{scenario}");
            assert_eq!(pass.verdict, Verdict::Pass, "{scenario} at budget");
            let fail = audit_record(&record(scenario, metric, budget + 0.1));
            assert_eq!(fail.verdict, Verdict::Fail, "{scenario} above budget");
            // A wrong metric name must not inherit the budget.
            let other = audit_record(&record(scenario, "other_ms", budget));
            assert_eq!(other.budget_p95, None, "{scenario}/other_ms");
        }
    }

    #[test]
    fn w70_typing_error_budgets_are_p50() {
        for (scenario, metric, budget) in [
            ("syntax_typing_error_doc_1k", "reparse_ms", 2.0),
            ("syntax_typing_error_doc_10k", "reparse_ms", 3.0),
            ("syntax_typing_error_doc_50k", "reparse_ms", 5.0),
            ("syntax_first_highlight_cold", "first_highlight_ms", 25.0),
        ] {
            let mut rec = record(scenario, metric, 99.0);
            rec.p50 = budget;
            let pass = audit_record(&rec);
            assert_eq!(pass.budget_p50, Some(budget), "{scenario}");
            assert_eq!(pass.budget_p95, None, "{scenario}");
            assert_eq!(pass.verdict, Verdict::Pass, "{scenario} at p50 budget");
            rec.p50 = budget + 0.01;
            assert_eq!(audit_record(&rec).verdict, Verdict::Fail, "{scenario}");
            let other = audit_record(&record(scenario, "other_ms", budget));
            assert_eq!(other.budget_p50, None, "{scenario}/other_ms");
        }
        let mut rec = record("syntax_typing_error_doc_1k", "reparse_ms", 1.5);
        rec.p50 = 1.5;
        let table = format_audit_table(&[audit_record(&rec)]);
        assert!(table.contains("2.00 p50"), "{table}");
    }

    #[test]
    fn scenarios_without_budget_are_no_budget() {
        for (scenario, metric) in [
            ("diff_single_line_5mb", "diff_ms"),
            ("coords_batch_5k", "coords_batch_ms"),
            ("apply_local_echo_reconcile", "apply_local_echo_ms"),
            ("snapshot_10mb", "snapshot_ms"),
            ("unknown_scenario", "diff_ms"),
            ("diff_10mb", "some_other_metric"),
        ] {
            let row = audit_record(&record(scenario, metric, 123.0));
            assert_eq!(row.budget_p95, None, "{scenario}/{metric}");
            assert_eq!(row.verdict, Verdict::NoBudget, "{scenario}/{metric}");
        }
    }

    #[test]
    fn non_ms_records_have_no_budget() {
        let row = audit_record(&record_unit("diff_10mb", "diff_ms", "us", 1.0));
        assert_eq!(row.budget_p95, None);
        assert_eq!(row.verdict, Verdict::NoBudget);
    }

    #[test]
    fn typing_replay_rows_are_no_budget_with_full_text_and_adr_note() {
        let mut rec = record("typing_replay", "typing_pair_ms", 12.0);
        rec.full_text_bytes_per_rev = 10_485_760.0;
        let row = audit_record(&rec);
        assert_eq!(row.verdict, Verdict::NoBudget);
        assert_eq!(row.full_text_bytes_per_rev, Some(10_485_760.0));
        assert!(row.note.contains("ADR-0013"), "{}", row.note);
        assert!(row.note.contains("0 B/rev"), "{}", row.note);
        let table = format_audit_table(&[row]);
        assert!(table.contains("full_text_B/rev"), "{table}");
        assert!(table.contains("10485760"), "{table}");
        assert!(table.contains("ADR-0013"), "{table}");
        assert!(table.contains("Method"), "{table}");
        let row_lines = table.lines().count();
        assert_eq!(row_lines, 3, "header + divider + one row: {table}");
        let oracle = audit_record(&record("typing_replay", "memcpy_oracle_ms", 1.0));
        assert_eq!(oracle.full_text_bytes_per_rev, None);
        assert_eq!(oracle.verdict, Verdict::NoBudget);
    }

    #[test]
    fn audit_records_has_failures_and_table() {
        let records = vec![
            record("diff_256kb_scattered", "diff_ms", 4.0),
            record("coords_batch_5k", "coords_batch_ms", 1.0),
            record("diff_10mb", "diff_ms", 6.0),
        ];
        let rows = audit_records(&records);
        assert_eq!(rows.len(), 3);
        assert_eq!(rows[0].verdict, Verdict::Pass);
        assert_eq!(rows[1].verdict, Verdict::NoBudget);
        assert_eq!(rows[2].verdict, Verdict::Fail);
        assert!(has_failures(&rows));
        assert!(!has_failures(&rows[..2]));

        let table = format_audit_table(&rows);
        assert!(table.contains("diff_256kb_scattered"), "{table}");
        assert!(table.contains("coords_batch_5k"), "{table}");
        assert!(table.contains("PASS"), "{table}");
        assert!(table.contains("FAIL"), "{table}");
        assert!(table.contains("NO-BUDGET"), "{table}");
        assert!(table.contains("5.00"), "{table}");
        assert_eq!(table.lines().count(), 2 + rows.len(), "{table}");

        assert!(format_audit_table(&[]).contains("(no records)"));
        assert!(!has_failures(&[]));
    }

    #[test]
    fn audit_row_prints_method_fixture_load_p50_min_p95_on_one_line() {
        let mut rec = record("find_next_10mb_literal", "find_ms", 12.0);
        rec.load_avg_1m = Some(0.5);
        rec.method = "method with\nnewline".to_string();
        rec.samples = vec![8.0, 12.0, 20.0];
        rec.p50 = 12.0;
        rec.p95 = 20.0;
        let row = audit_record(&rec);
        assert_eq!(row.min, 8.0);
        assert_eq!(row.load_avg_1m, Some(0.5));
        let table = format_audit_table(&[row]);
        assert_eq!(table.lines().count(), 3, "{table}");
        for needle in [
            "test-fixture",
            "0.50",
            "12.0000",
            "8.0000",
            "20.0000",
            "method with newline",
        ] {
            assert!(table.contains(needle), "missing {needle}: {table}");
        }
    }
}
