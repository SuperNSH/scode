//! Scenario runner for the `scode-doc` root core (PRD 100 section 4,
//! layer 4 minus the app/UI parts, which do not exist yet).
//!
//! Every scenario is a pure function of a [`ScenarioScale`]: the
//! production scale builds the full-size fixtures from the brief and
//! collects at least 30 timed samples per metric (the typing metrics
//! collect one sample per trace step, at least 300 steps); the tiny
//! scale shrinks fixtures, steps and sample counts so `cargo test`
//! can run every scenario fast. Measurement rules shared by all
//! scenarios (PRD 100 section 3):
//! - warmup operations run untimed before timed samples are taken;
//! - outliers are never dropped: every timed sample is kept in the
//!   record's `samples` array and included in p50/p95/p99;
//! - `allocs_per_op` / `bytes_per_op` come from the counting
//!   allocator over the timed operations only (warmup excluded),
//!   accumulated per timed segment with [`AllocGuard`];
//! - records carry an honest [`BuildInfo`](crate::stats::BuildInfo).

use crate::alloc_tracker::{AllocDelta, AllocGuard};
use crate::fixtures::{
    TraceStep, floor_char_boundary, generate_sorted_positions, generate_typing_trace, rust_lines,
    single_line_json, sized_code,
};
use crate::stats::{BenchRecord, BuildInfo};
use scode_doc::{DiffScratch, Rope, ShadowDoc, apply_byte_edits_to_string, diff_ropes};
use scode_proto::{DocId, DocumentConfig, TextEdit};
use std::sync::OnceLock;
use std::time::Instant;

/// Canonical scenario names, in `--all` order. `observe_typing_large`
/// produces two records (1 MiB and 10 MiB fixtures).
pub const ALL_SCENARIOS: &[&str] = &[
    "observe_typing_10k_lines",
    "observe_typing_large",
    "diff_256kb_scattered",
    "diff_10mb",
    "diff_single_line_5mb",
    "coords_batch_5k",
    "apply_local_echo_reconcile",
    "snapshot_10mb",
];

/// Fixture sizes and repetition counts for the scenarios. The
/// production [`Default`] matches the brief (at least 300 typing
/// steps, at least 30 timed samples, 5,000 coord offsets, 1,000
/// echo pairs); [`ScenarioScale::tiny`] shrinks every dimension for
/// tests. Byte sizes are bytes (KiB/MiB = 1024-based, labelled as
/// such in fixture names).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ScenarioScale {
    /// Trace steps replayed per typing run.
    pub trace_steps: usize,
    /// Timed typing replays pooled into one record.
    pub typing_replays: usize,
    /// Leading trace steps replayed once, untimed, as typing warmup.
    pub typing_warmup_steps: usize,
    /// Timed repetitions for diff / coords / snapshot scenarios.
    pub samples: usize,
    /// `apply_local` + echo `observe` pairs.
    pub echo_pairs: usize,
    /// Sorted byte offsets in one coords batch.
    pub coords_count: usize,
    /// Lines in the rust-lines fixture (typing 10k and coords).
    pub typing_lines: usize,
    /// Typing-large fixture #1 size in bytes (1 MiB production).
    pub large_1mb_bytes: usize,
    /// Typing-large fixture #2 size in bytes (10 MiB production).
    pub large_10mb_bytes: usize,
    /// `diff_256kb_scattered` fixture size in bytes (256 KiB).
    pub diff_256kb_bytes: usize,
    /// `diff_10mb` fixture size in bytes (10 MiB).
    pub diff_10mb_bytes: usize,
    /// `diff_single_line_5mb` fixture size in bytes (5 MiB).
    pub single_line_bytes: usize,
    /// `apply_local_echo_reconcile` fixture size in bytes (256 KiB).
    pub echo_bytes: usize,
    /// `snapshot_10mb` fixture size in bytes (10 MiB).
    pub snapshot_bytes: usize,
}

impl Default for ScenarioScale {
    fn default() -> Self {
        Self {
            trace_steps: 320,
            typing_replays: 1,
            typing_warmup_steps: 32,
            samples: 30,
            echo_pairs: 1_000,
            coords_count: 5_000,
            typing_lines: 10_000,
            large_1mb_bytes: 1024 * 1024,
            large_10mb_bytes: 10 * 1024 * 1024,
            diff_256kb_bytes: 256 * 1024,
            diff_10mb_bytes: 10 * 1024 * 1024,
            single_line_bytes: 5 * 1024 * 1024,
            echo_bytes: 256 * 1024,
            snapshot_bytes: 10 * 1024 * 1024,
        }
    }
}

impl ScenarioScale {
    /// Small fixtures and counts so every scenario runs fast in tests.
    pub fn tiny() -> Self {
        Self {
            trace_steps: 16,
            typing_replays: 1,
            typing_warmup_steps: 4,
            samples: 3,
            echo_pairs: 8,
            coords_count: 32,
            typing_lines: 24,
            large_1mb_bytes: 4096,
            large_10mb_bytes: 8192,
            diff_256kb_bytes: 4096,
            diff_10mb_bytes: 8192,
            single_line_bytes: 4096,
            echo_bytes: 4096,
            snapshot_bytes: 8192,
        }
    }

    fn validate(&self) -> Result<(), String> {
        if self.trace_steps == 0
            || self.typing_replays == 0
            || self.typing_warmup_steps == 0
            || self.samples == 0
            || self.echo_pairs == 0
            || self.coords_count == 0
            || self.typing_lines == 0
            || self.large_1mb_bytes == 0
            || self.large_10mb_bytes == 0
            || self.diff_256kb_bytes == 0
            || self.diff_10mb_bytes == 0
            || self.single_line_bytes == 0
            || self.echo_bytes == 0
            || self.snapshot_bytes == 0
        {
            return Err("scenario scale fields must all be non-zero".to_string());
        }
        Ok(())
    }
}

/// True when `name` is a canonical scenario name.
pub fn is_known_scenario(name: &str) -> bool {
    ALL_SCENARIOS.contains(&name)
}

fn commit_id() -> String {
    static COMMIT: OnceLock<String> = OnceLock::new();
    COMMIT
        .get_or_init(|| {
            let output = std::process::Command::new("git")
                .args(["rev-parse", "HEAD"])
                .output();
            match output {
                Ok(out) if out.status.success() => {
                    let text = String::from_utf8_lossy(&out.stdout);
                    let token = text.split_whitespace().next().unwrap_or("");
                    if token.is_empty() {
                        "unknown".to_string()
                    } else {
                        token.to_string()
                    }
                }
                _ => "unknown".to_string(),
            }
        })
        .clone()
}

fn make_record(
    scenario: &str,
    metric: &str,
    fixture: &str,
    samples_ns: &[u64],
    alloc: &AllocDelta,
    ops: usize,
) -> BenchRecord {
    let mut record =
        BenchRecord::from_ns_samples(commit_id(), scenario, metric, fixture, "ms", samples_ns);
    // Honest build info: debug_assertions via cfg!, OPT_LEVEL via
    // Cargo's environment when present, lto stays "unknown" (a
    // binary cannot introspect it; see BuildInfo::current).
    record.build = BuildInfo::current();
    record.set_alloc_delta(alloc, ops);
    record
}

/// Accumulate one segment's allocator delta into a running total.
fn add_alloc_delta(total: &mut AllocDelta, delta: AllocDelta) {
    if total.alloc_count == 0 && total.bytes_allocated == 0 && total.live_bytes_start == 0 {
        total.live_bytes_start = delta.live_bytes_start;
    }
    total.alloc_count += delta.alloc_count;
    total.realloc_count += delta.realloc_count;
    total.dealloc_count += delta.dealloc_count;
    total.bytes_allocated += delta.bytes_allocated;
    total.bytes_deallocated += delta.bytes_deallocated;
    total.net_bytes += delta.net_bytes;
    total.live_bytes_end = delta.live_bytes_end;
    total.peak_live_bytes = total.peak_live_bytes.max(delta.peak_live_bytes);
}

/// Run one segment, returning its result, elapsed nanoseconds, and
/// the allocator delta attributed to the segment alone.
fn timed_segment<F, R>(op: F) -> (R, u64, AllocDelta)
where
    F: FnOnce() -> R,
{
    let guard = AllocGuard::start();
    let start = Instant::now();
    let result = op();
    let elapsed_ns = u64::try_from(start.elapsed().as_nanos()).unwrap_or(u64::MAX);
    let delta = guard.finish();
    (result, elapsed_ns, delta)
}

struct Measured {
    samples_ns: Vec<u64>,
    alloc: AllocDelta,
}

/// Warmup, then `reps` timed repetitions of the same operation,
/// accumulating per-repetition allocator deltas.
fn measure_repeated<F: FnMut()>(warmup: usize, reps: usize, mut op: F) -> Measured {
    for _ in 0..warmup {
        op();
    }
    let mut samples_ns = Vec::with_capacity(reps);
    let mut alloc = AllocDelta::default();
    for _ in 0..reps {
        let (_, ns, delta) = timed_segment(&mut op);
        add_alloc_delta(&mut alloc, delta);
        samples_ns.push(ns);
    }
    Measured { samples_ns, alloc }
}

fn warmup_reps(samples: usize) -> usize {
    samples.min(3)
}

/// Five single-character replacements spread across `base`
/// (ASCII fixtures only in this harness, so 1-byte replacements keep
/// every later offset valid). Gives the diff engine several
/// separated middle spans to reconcile.
fn scattered_variant(base: &str) -> String {
    let mut out = base.to_owned();
    for idx in 0..5usize {
        let approx = base.len() * (idx + 1) / 6;
        let pos = floor_char_boundary(&out, approx);
        if pos >= out.len() {
            continue;
        }
        let ch = out[pos..].chars().next().expect("pos inside text");
        let replacement = if ch == 'Z' || ch == '\n' { 'Y' } else { 'Z' };
        debug_assert_eq!(ch.len_utf8(), 1, "scattered fixtures are ASCII");
        debug_assert_eq!(replacement.len_utf8(), 1);
        out.replace_range(pos..pos + ch.len_utf8(), &replacement.to_string());
    }
    out
}

/// Replay `trace` through a fresh mirror of `text`, applying each
/// step to the editor string first (untimed setup, exactly like an
/// Editor value change) and then observing it. Jump steps observe
/// the unchanged value, exercising the no-change path. Verifies the
/// mirror equals the editor value at the end of the replay.
fn typing_replay(
    text: &str,
    trace: &[TraceStep],
    collect: bool,
) -> Result<(Vec<u64>, AllocDelta), String> {
    let mut editor = text.to_string();
    let mut doc = ShadowDoc::new(DocId(1), text);
    let mut samples_ns = Vec::with_capacity(if collect { trace.len() } else { 0 });
    let mut alloc = AllocDelta::default();
    for step in trace {
        step.apply(&mut editor);
        if collect {
            let (result, ns, delta) = timed_segment(|| doc.observe(&editor));
            let result = result.map_err(|e| format!("observe_typing: observe failed: {e}"))?;
            std::hint::black_box(result);
            add_alloc_delta(&mut alloc, delta);
            samples_ns.push(ns);
        } else {
            let result = doc
                .observe(&editor)
                .map_err(|e| format!("observe_typing: observe failed: {e}"))?;
            std::hint::black_box(result);
        }
    }
    if doc.text() != editor {
        return Err("observe_typing: mirror diverged from editor value after replay".to_string());
    }
    if collect && doc.metrics.observe_calls != trace.len() as u64 {
        return Err(format!(
            "observe_typing: expected {} observe calls, got {}",
            trace.len(),
            doc.metrics.observe_calls
        ));
    }
    Ok((samples_ns, alloc))
}

fn observe_typing_record(
    scenario: &str,
    fixture: &str,
    text: &str,
    scale: &ScenarioScale,
) -> Result<BenchRecord, String> {
    let trace = generate_typing_trace(text, scale.trace_steps, 42);
    let warmup_end = scale.typing_warmup_steps.min(trace.len());
    typing_replay(text, &trace[..warmup_end], false)?;
    let mut samples_ns = Vec::with_capacity(scale.trace_steps * scale.typing_replays);
    let mut alloc = AllocDelta::default();
    for _ in 0..scale.typing_replays {
        let (replay_samples, replay_alloc) = typing_replay(text, &trace, true)?;
        samples_ns.extend(replay_samples);
        add_alloc_delta(&mut alloc, replay_alloc);
    }
    let ops = samples_ns.len();
    Ok(make_record(
        scenario,
        "observe_to_delta_ms",
        fixture,
        &samples_ns,
        &alloc,
        ops,
    ))
}

fn verify_diff(
    scenario: &str,
    old_text: &str,
    old_rope: &Rope,
    new_text: &str,
    config: &DocumentConfig,
    scratch: &mut DiffScratch,
) -> Result<(), String> {
    let result = diff_ropes(old_rope, new_text, config, scratch);
    let rebuilt = apply_byte_edits_to_string(old_text, &result.byte_edits)
        .map_err(|e| format!("{scenario}: applying produced edits failed: {e}"))?;
    if rebuilt != new_text {
        return Err(format!(
            "{scenario}: diff edits do not reconstruct the new text"
        ));
    }
    Ok(())
}

fn diff_record(
    scenario: &str,
    fixture: &str,
    text_a: String,
    text_b: String,
    scale: &ScenarioScale,
) -> Result<BenchRecord, String> {
    let rope_a = Rope::from_str(&text_a);
    let rope_b = Rope::from_str(&text_b);
    let config = DocumentConfig::default();
    let mut scratch = DiffScratch::new();
    // Untimed correctness check in both directions (also warms scratch).
    verify_diff(scenario, &text_a, &rope_a, &text_b, &config, &mut scratch)?;
    verify_diff(scenario, &text_b, &rope_b, &text_a, &config, &mut scratch)?;
    let mut forward = true;
    let measured = measure_repeated(warmup_reps(scale.samples), scale.samples, || {
        let result = if forward {
            diff_ropes(&rope_a, &text_b, &config, &mut scratch)
        } else {
            diff_ropes(&rope_b, &text_a, &config, &mut scratch)
        };
        forward = !forward;
        std::hint::black_box(&result);
    });
    let ops = measured.samples_ns.len();
    Ok(make_record(
        scenario,
        "diff_ms",
        fixture,
        &measured.samples_ns,
        &measured.alloc,
        ops,
    ))
}

fn verify_coords(doc: &ShadowDoc, offsets: &[u32], scenario: &str) -> Result<(), String> {
    let mut batch = Vec::with_capacity(offsets.len());
    doc.batch_byte_to_line_col(offsets, &mut batch)
        .map_err(|e| format!("{scenario}: batch_byte_to_line_col failed: {e}"))?;
    if batch.len() != offsets.len() {
        return Err(format!(
            "{scenario}: batch produced {} rows for {} offsets",
            batch.len(),
            offsets.len()
        ));
    }
    for (idx, &offset) in offsets.iter().enumerate() {
        let single = doc
            .byte_to_line_col(offset)
            .map_err(|e| format!("{scenario}: byte_to_line_col failed: {e}"))?;
        if single != batch[idx] {
            return Err(format!(
                "{scenario}: batch row {idx} disagrees with single lookup"
            ));
        }
    }
    Ok(())
}

fn coords_record(text: &str, scale: &ScenarioScale) -> Result<BenchRecord, String> {
    let scenario = "coords_batch_5k";
    let doc = ShadowDoc::new(DocId(2), text);
    let positions = generate_sorted_positions(text, scale.coords_count, 99);
    let mut offsets: Vec<u32> = Vec::with_capacity(positions.len());
    for pos in positions {
        offsets
            .push(u32::try_from(pos).map_err(|_| format!("{scenario}: offset {pos} exceeds u32"))?);
    }
    // Untimed correctness check against per-offset lookups.
    verify_coords(&doc, &offsets, scenario)?;
    let mut out: Vec<scode_proto::LineCol> = Vec::with_capacity(offsets.len());
    let measured = measure_repeated(warmup_reps(scale.samples), scale.samples, || {
        doc.batch_byte_to_line_col(&offsets, &mut out)
            .expect("coords_batch_5k: verified offsets must convert");
        std::hint::black_box(&out);
    });
    let fixture = format!(
        "rust-lines-{}-coords-{}",
        scale.typing_lines, scale.coords_count
    );
    let ops = measured.samples_ns.len();
    Ok(make_record(
        scenario,
        "coords_batch_ms",
        &fixture,
        &measured.samples_ns,
        &measured.alloc,
        ops,
    ))
}

/// One echo sequence on a fresh mirror: `pairs` rounds of
/// `apply_local` (insert `Z` at an advancing mid-document cursor)
/// followed by the matching editor echo through `observe`. The
/// editor-string update between the two calls is untimed setup, so
/// a sample is the sum of the two timed segments. Returns the
/// samples (empty when `collect` is false), the allocator total,
/// and the mirror's `echo_hits` counter.
fn echo_replay(
    text: &str,
    pairs: usize,
    collect: bool,
) -> Result<(Vec<u64>, AllocDelta, u64), String> {
    let scenario = "apply_local_echo_reconcile";
    let mut doc = ShadowDoc::new(DocId(3), text);
    let mut editor = text.to_string();
    let start_byte = floor_char_boundary(text, text.len() / 2);
    let start_utf16 = doc
        .byte_to_utf16(
            u32::try_from(start_byte).map_err(|_| format!("{scenario}: cursor exceeds u32"))?,
        )
        .map_err(|e| format!("{scenario}: byte_to_utf16 failed: {e}"))?;
    let mut samples_ns = Vec::with_capacity(if collect { pairs } else { 0 });
    let mut alloc = AllocDelta::default();
    for (cursor_byte, cursor_utf16) in (start_byte..).zip(start_utf16..).take(pairs) {
        let edit = TextEdit::insert(cursor_utf16, "Z");
        if collect {
            let (applied, ns_apply, delta_apply) =
                timed_segment(|| doc.apply_local(std::slice::from_ref(&edit)));
            applied.map_err(|e| format!("{scenario}: apply_local failed: {e}"))?;
            editor.insert(cursor_byte, 'Z');
            let (observed, ns_observe, delta_observe) = timed_segment(|| doc.observe(&editor));
            observed.map_err(|e| format!("{scenario}: observe failed: {e}"))?;
            add_alloc_delta(&mut alloc, delta_apply);
            add_alloc_delta(&mut alloc, delta_observe);
            samples_ns.push(ns_apply + ns_observe);
        } else {
            doc.apply_local(std::slice::from_ref(&edit))
                .map_err(|e| format!("{scenario}: apply_local failed: {e}"))?;
            editor.insert(cursor_byte, 'Z');
            let observed = doc
                .observe(&editor)
                .map_err(|e| format!("{scenario}: observe failed: {e}"))?;
            std::hint::black_box(observed);
        }
    }
    if doc.text() != editor {
        return Err(format!(
            "{scenario}: mirror diverged from editor value after echo replay"
        ));
    }
    Ok((samples_ns, alloc, doc.metrics.echo_hits))
}

fn echo_record(text: &str, scale: &ScenarioScale) -> Result<BenchRecord, String> {
    let scenario = "apply_local_echo_reconcile";
    // Warmup on a throwaway mirror so the timed mirror's echo_hits
    // counter starts at zero and can be asserted exactly.
    let warmup_pairs = scale.echo_pairs.min(4);
    echo_replay(text, warmup_pairs, false)?;
    let (samples_ns, alloc, echo_hits) = echo_replay(text, scale.echo_pairs, true)?;
    if echo_hits != scale.echo_pairs as u64 {
        return Err(format!(
            "{scenario}: expected {} echo hits, got {echo_hits}",
            scale.echo_pairs
        ));
    }
    let fixture = format!("sized-code-{}-bytes", text.len());
    let ops = samples_ns.len();
    Ok(make_record(
        scenario,
        "apply_local_echo_ms",
        &fixture,
        &samples_ns,
        &alloc,
        ops,
    ))
}

fn snapshot_record(text: &str, scale: &ScenarioScale) -> Result<BenchRecord, String> {
    let scenario = "snapshot_10mb";
    let doc = ShadowDoc::new(DocId(4), text);
    let probe = doc.snapshot();
    if probe.len_bytes != text.len() || probe.line_starts().len() != doc.len_lines() {
        return Err(format!(
            "{scenario}: snapshot metadata disagrees with the document"
        ));
    }
    let mut acc = 0u64;
    let measured = measure_repeated(warmup_reps(scale.samples), scale.samples, || {
        let snap = doc.snapshot();
        acc = acc.wrapping_add(snap.len_bytes as u64);
        std::hint::black_box(&snap);
    });
    std::hint::black_box(acc);
    let fixture = format!("sized-code-{}-bytes", text.len());
    let ops = measured.samples_ns.len();
    Ok(make_record(
        scenario,
        "snapshot_ms",
        &fixture,
        &measured.samples_ns,
        &measured.alloc,
        ops,
    ))
}

/// Run one canonical scenario at `scale`, returning its record(s)
/// (`observe_typing_large` returns the 1 MiB and 10 MiB records).
pub fn run_scenario(name: &str, scale: &ScenarioScale) -> Result<Vec<BenchRecord>, String> {
    scale.validate()?;
    match name {
        "observe_typing_10k_lines" => {
            let text = rust_lines(scale.typing_lines);
            let fixture = format!("rust-lines-{}", scale.typing_lines);
            Ok(vec![observe_typing_record(name, &fixture, &text, scale)?])
        }
        "observe_typing_large" => {
            let mut records = Vec::with_capacity(2);
            for bytes in [scale.large_1mb_bytes, scale.large_10mb_bytes] {
                let text = sized_code(bytes);
                let fixture = format!("sized-code-{bytes}-bytes");
                records.push(observe_typing_record(name, &fixture, &text, scale)?);
            }
            Ok(records)
        }
        "diff_256kb_scattered" => {
            let text_a = sized_code(scale.diff_256kb_bytes);
            let fixture = format!("sized-code-{}-bytes", text_a.len());
            let text_b = scattered_variant(&text_a);
            Ok(vec![diff_record(name, &fixture, text_a, text_b, scale)?])
        }
        "diff_10mb" => {
            let text_a = sized_code(scale.diff_10mb_bytes);
            let fixture = format!("sized-code-{}-bytes", text_a.len());
            let text_b = scattered_variant(&text_a);
            Ok(vec![diff_record(name, &fixture, text_a, text_b, scale)?])
        }
        "diff_single_line_5mb" => {
            let text_a = single_line_json(scale.single_line_bytes);
            let fixture = format!("single-line-json-{}-bytes", text_a.len());
            let text_b = scattered_variant(&text_a);
            Ok(vec![diff_record(name, &fixture, text_a, text_b, scale)?])
        }
        "coords_batch_5k" => {
            let text = rust_lines(scale.typing_lines);
            Ok(vec![coords_record(&text, scale)?])
        }
        "apply_local_echo_reconcile" => {
            let text = sized_code(scale.echo_bytes);
            Ok(vec![echo_record(&text, scale)?])
        }
        "snapshot_10mb" => {
            let text = sized_code(scale.snapshot_bytes);
            Ok(vec![snapshot_record(&text, scale)?])
        }
        other => Err(format!(
            "unknown scenario {other:?}; known scenarios: {}",
            ALL_SCENARIOS.join(", ")
        )),
    }
}

/// Run several canonical scenarios in order, concatenating records.
pub fn run_scenarios(names: &[&str], scale: &ScenarioScale) -> Result<Vec<BenchRecord>, String> {
    let mut records = Vec::new();
    for name in names {
        records.extend(run_scenario(name, scale)?);
    }
    Ok(records)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::stats::{compare_records, load_records};

    #[test]
    fn production_scale_meets_brief_minimums() {
        let scale = ScenarioScale::default();
        assert!(scale.trace_steps >= 300, "typing steps");
        assert!(scale.samples >= 30, "timed samples");
        assert_eq!(scale.echo_pairs, 1_000);
        assert_eq!(scale.coords_count, 5_000);
        assert_eq!(scale.typing_lines, 10_000);
        assert_eq!(scale.diff_256kb_bytes, 256 * 1024);
        assert_eq!(scale.diff_10mb_bytes, 10 * 1024 * 1024);
        assert_eq!(scale.single_line_bytes, 5 * 1024 * 1024);
        assert_eq!(scale.snapshot_bytes, 10 * 1024 * 1024);
        assert_eq!(scale.large_1mb_bytes, 1024 * 1024);
        assert_eq!(scale.large_10mb_bytes, 10 * 1024 * 1024);
    }

    #[test]
    fn tiny_scale_runs_every_scenario() {
        let scale = ScenarioScale::tiny();
        let records = run_scenarios(ALL_SCENARIOS, &scale).expect("tiny scenarios run");
        // 8 canonical scenarios; observe_typing_large yields 2 records.
        assert_eq!(records.len(), ALL_SCENARIOS.len() + 1);
        for record in &records {
            assert_eq!(record.schema, 1, "{record:?}");
            assert_eq!(record.unit, "ms", "{record:?}");
            assert!(!record.samples.is_empty(), "{record:?}");
            assert!(
                record.samples.iter().all(|v| v.is_finite() && *v >= 0.0),
                "{record:?}"
            );
            assert!(record.build.debug_assertions == cfg!(debug_assertions));
            assert_eq!(record.build.lto, "unknown");
            assert!(!record.build.opt_level.is_empty());
        }
        let typing_large: Vec<_> = records
            .iter()
            .filter(|r| r.scenario == "observe_typing_large")
            .collect();
        assert_eq!(typing_large.len(), 2);
        assert_ne!(typing_large[0].fixture, typing_large[1].fixture);
    }

    #[test]
    fn unknown_scenario_is_rejected() {
        let scale = ScenarioScale::tiny();
        let err = run_scenario("no_such_scenario", &scale).unwrap_err();
        assert!(err.contains("unknown scenario"), "{err}");
        assert!(err.contains("observe_typing_10k_lines"), "{err}");
        assert!(!is_known_scenario("no_such_scenario"));
        assert!(is_known_scenario("observe_typing_large"));
    }

    #[test]
    fn typing_samples_equal_trace_steps() {
        let scale = ScenarioScale::tiny();
        let text = rust_lines(scale.typing_lines);
        let record = observe_typing_record("observe_typing_10k_lines", "tiny", &text, &scale)
            .expect("typing record");
        assert_eq!(record.metric, "observe_to_delta_ms");
        assert_eq!(
            record.samples.len(),
            scale.trace_steps * scale.typing_replays
        );
    }

    #[test]
    fn echo_replay_hits_every_pair() {
        let scale = ScenarioScale::tiny();
        let text = sized_code(scale.echo_bytes);
        let (samples, _alloc, echo_hits) =
            echo_replay(&text, scale.echo_pairs, true).expect("echo replay");
        assert_eq!(samples.len(), scale.echo_pairs);
        assert_eq!(echo_hits, scale.echo_pairs as u64);
        // The scenario wrapper asserts the same invariant internally.
        let record = echo_record(&text, &scale).expect("echo record");
        assert_eq!(record.samples.len(), scale.echo_pairs);
        assert_eq!(record.metric, "apply_local_echo_ms");
    }

    #[test]
    fn scattered_variant_diff_reconstructs() {
        let base = sized_code(4096);
        let variant = scattered_variant(&base);
        assert_ne!(base, variant);
        assert_eq!(base.len(), variant.len());
        let rope = Rope::from_str(&base);
        let config = DocumentConfig::default();
        let mut scratch = DiffScratch::new();
        let result = diff_ropes(&rope, &variant, &config, &mut scratch);
        assert!(!result.is_empty(), "scattered variant must diff non-empty");
        let rebuilt = apply_byte_edits_to_string(&base, &result.byte_edits).expect("apply edits");
        assert_eq!(rebuilt, variant);
    }

    #[test]
    fn snapshot_reports_bytes_per_op() {
        let scale = ScenarioScale::tiny();
        let text = sized_code(scale.snapshot_bytes);
        let record = snapshot_record(&text, &scale).expect("snapshot record");
        assert_eq!(record.samples.len(), scale.samples);
        assert!(
            record.p95 >= record.p50 && record.p99 >= record.p95,
            "{record:?}"
        );
        // Since wave 2 a snapshot is an O(1) rope clone plus scalar copies with
        // a lazily shared line-start table, so its own allocation count is 0.
        // The counting allocator is global and tests run in parallel, so other
        // tests' allocations can land inside this window: only the sanity
        // bounds are asserted here. The 0-alloc property itself is covered by
        // scode-doc's snapshot tests and the release audit (bytes/op = 0).
        assert!(
            record.allocs_per_op >= 0.0 && record.bytes_per_op >= 0.0,
            "{record:?}"
        );
    }

    #[test]
    fn json_array_round_trips_through_compare_records() {
        let scale = ScenarioScale::tiny();
        let records =
            run_scenarios(&["diff_10mb", "coords_batch_5k"], &scale).expect("tiny records");
        assert_eq!(records.len(), 2);

        let dir = std::env::temp_dir().join(format!(
            "scode-bench-scenario-json-test-{}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("records.json");
        std::fs::write(&path, serde_json::to_string_pretty(&records).unwrap()).unwrap();
        let loaded = load_records(&path).expect("load array records");
        let _ = std::fs::remove_file(&path);

        assert_eq!(loaded, records);
        let rows = compare_records(&loaded, &records);
        assert_eq!(rows.len(), records.len());
        assert!(
            rows.iter()
                .all(|row| row.status == crate::stats::ComparisonStatus::Unchanged),
            "identical records must compare Unchanged: {rows:?}"
        );
    }
}
