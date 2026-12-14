//! Scenario runner for the `scode-doc` root core plus the W6
//! syntax / index / workspace / LSP core scenarios (PRD 100
//! section 4, layer 4 minus the app/UI parts, which do not exist yet).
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
    SplitMix64, TraceStep, floor_char_boundary, generate_sorted_positions, generate_typing_trace,
    rust_lines, single_line_json, sized_code, utf16le_bytes,
};
use crate::stats::{BenchRecord, BuildInfo};
use scode_doc::{DiffScratch, Rope, ShadowDoc, apply_byte_edits_to_string, diff_ropes};
use scode_index::{FileIndex, StoragePaths};
use scode_proto::{ByteRange, DocId, DocumentConfig, TextEdit};
use scode_syntax::{Document, InputEdit, Pack, Registry, input_edit};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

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
    "syntax_initial_highlight_1k",
    "syntax_reparse_1char_1k",
    "syntax_register_pack",
    "index_100k_warm",
    "quick_open_100k",
    "workspace_save_1mb",
    "workspace_detect_encoding_1mb",
    "lsp_client_overhead",
    "lsp_diagnostics_5k",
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
    /// Lines in the syntax fixtures (initial highlight + reparse).
    pub syntax_lines: usize,
    /// Single-char edits timed in `syntax_reparse_1char_1k` (one
    /// sample per edit; production is at least 300).
    pub reparse_edits: usize,
    /// Files in the generated index tree (`index_100k_warm` /
    /// `quick_open_100k`); production is 100,000, cached on disk.
    pub index_files: usize,
    /// Timed quick-open queries (production at least 30).
    pub quick_open_queries: usize,
    /// `workspace_save_1mb` fixture size in bytes (1 MiB production).
    pub workspace_save_bytes: usize,
    /// Bytes per encoding fixture in `workspace_detect_encoding_1mb`
    /// (1 MiB UTF-8 and 1 MiB UTF-16LE production).
    pub detect_bytes: usize,
    /// Diagnostics in the `lsp_diagnostics_5k` fixture (5,000 prod).
    pub diagnostics_count: usize,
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
            syntax_lines: 1_000,
            reparse_edits: 320,
            index_files: 100_000,
            quick_open_queries: 30,
            workspace_save_bytes: 1024 * 1024,
            detect_bytes: 1024 * 1024,
            diagnostics_count: 5_000,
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
            syntax_lines: 24,
            reparse_edits: 12,
            index_files: 150,
            quick_open_queries: 5,
            workspace_save_bytes: 4096,
            detect_bytes: 4096,
            diagnostics_count: 24,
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
            || self.syntax_lines == 0
            || self.reparse_edits == 0
            || self.index_files == 0
            || self.quick_open_queries == 0
            || self.workspace_save_bytes == 0
            || self.detect_bytes == 0
            || self.diagnostics_count == 0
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

/// Warmup (untimed), then `reps` timed repetitions of a fallible
/// operation, accumulating allocator deltas over timed reps only.
/// A failed rep aborts the scenario with that error (no sample).
fn measure_fallible<F: FnMut() -> Result<(), String>>(
    warmup: usize,
    reps: usize,
    mut op: F,
) -> Result<Measured, String> {
    for _ in 0..warmup {
        op()?;
    }
    let mut samples_ns = Vec::with_capacity(reps);
    let mut alloc = AllocDelta::default();
    for _ in 0..reps {
        let (result, ns, delta) = timed_segment(&mut op);
        result?;
        add_alloc_delta(&mut alloc, delta);
        samples_ns.push(ns);
    }
    Ok(Measured { samples_ns, alloc })
}

/// Like [`measure_fallible`], but each rep's input is built by
/// `prep` untimed (fresh document / cloned pack spec) and handed
/// to `timed` by value inside the timed segment, so setup work
/// and input construction never enter a sample.
fn measure_prepared<T, P, F>(
    warmup: usize,
    reps: usize,
    mut prep: P,
    mut timed: F,
) -> Result<Measured, String>
where
    P: FnMut() -> Result<T, String>,
    F: FnMut(T) -> Result<(), String>,
{
    for _ in 0..warmup {
        let value = prep()?;
        timed(value)?;
    }
    let mut samples_ns = Vec::with_capacity(reps);
    let mut alloc = AllocDelta::default();
    for _ in 0..reps {
        let value = prep()?;
        let guard = AllocGuard::start();
        let start = Instant::now();
        let result = timed(value);
        let elapsed_ns = u64::try_from(start.elapsed().as_nanos()).unwrap_or(u64::MAX);
        let delta = guard.finish();
        result?;
        add_alloc_delta(&mut alloc, delta);
        samples_ns.push(elapsed_ns);
    }
    Ok(Measured { samples_ns, alloc })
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

fn syntax_registry() -> Result<(Registry, scode_syntax::LanguageId), String> {
    let mut registry = Registry::new();
    scode_languages::register_all(&mut registry)
        .map_err(|e| format!("syntax: register_all failed: {e}"))?;
    let rust = registry
        .by_name("rust")
        .ok_or_else(|| "syntax: builtin registry has no rust pack".to_string())?;
    Ok((registry, rust))
}

fn syntax_highlight_record(text: &str, scale: &ScenarioScale) -> Result<BenchRecord, String> {
    let scenario = "syntax_initial_highlight_1k";
    let (registry, rust) = syntax_registry()?;
    let measured = measure_fallible(warmup_reps(scale.samples), scale.samples, || {
        let doc = Document::open(&registry, rust, text)
            .map_err(|e| format!("{scenario}: open failed: {e}"))?;
        let batch = doc.highlight(
            ByteRange {
                start: 0,
                end: doc.len_bytes(),
            },
            Duration::from_secs(60),
        );
        if batch.tokens.is_empty() {
            return Err(format!("{scenario}: highlight produced no tokens"));
        }
        std::hint::black_box(batch.tokens.len());
        Ok(())
    })?;
    let fixture = format!("rust-lines-{}", text.lines().count());
    let ops = measured.samples_ns.len();
    Ok(make_record(
        scenario,
        "highlight_ms",
        &fixture,
        &measured.samples_ns,
        &measured.alloc,
        ops,
    ))
}

fn syntax_reparse_record(text: &str, scale: &ScenarioScale) -> Result<BenchRecord, String> {
    let scenario = "syntax_reparse_1char_1k";
    let (registry, rust) = syntax_registry()?;
    let mut rng = SplitMix64::new(42);
    let warmup = scale.reparse_edits.min(16);
    let measured = measure_prepared(
        warmup,
        scale.reparse_edits,
        || {
            let pos = floor_char_boundary(text, rng.next_usize(text.len().max(1)));
            let doc = Document::open(&registry, rust, text)
                .map_err(|e| format!("{scenario}: open failed: {e}"))?;
            let mut new_text = text.to_string();
            new_text.insert(pos, 'x');
            let at = u32::try_from(pos)
                .map_err(|_| format!("{scenario}: edit position {pos} exceeds u32"))?;
            let edit: InputEdit = input_edit(text, ByteRange { start: at, end: at }, "x")
                .map_err(|e| format!("{scenario}: input_edit failed: {e}"))?;
            Ok((doc, new_text, edit))
        },
        |(mut doc, new_text, edit)| {
            doc.edited(std::slice::from_ref(&edit));
            let changed = doc
                .reparse(&new_text)
                .map_err(|e| format!("{scenario}: reparse failed: {e}"))?;
            std::hint::black_box(changed.len());
            Ok(())
        },
    )?;
    let fixture = format!("rust-lines-{}", text.lines().count());
    let ops = measured.samples_ns.len();
    Ok(make_record(
        scenario,
        "reparse_ms",
        &fixture,
        &measured.samples_ns,
        &measured.alloc,
        ops,
    ))
}

fn syntax_register_record(scale: &ScenarioScale) -> Result<BenchRecord, String> {
    let scenario = "syntax_register_pack";
    let prepared = scode_languages::builtin_packs()
        .map_err(|e| format!("{scenario}: builtin_packs failed: {e}"))?;
    let rust_spec = prepared
        .into_iter()
        .find(|spec| spec.id == "rust")
        .ok_or_else(|| format!("{scenario}: no builtin rust pack"))?;
    let measured = measure_prepared(
        warmup_reps(scale.samples),
        scale.samples,
        || Ok(rust_spec.clone()),
        |spec| {
            let (pack, warnings) = Pack::compile(spec)
                .map_err(|e| format!("{scenario}: Pack::compile failed: {e}"))?;
            let mut registry = Registry::new();
            let register_warnings = registry
                .register(pack)
                .map_err(|e| format!("{scenario}: register failed: {e}"))?;
            std::hint::black_box((warnings.len(), register_warnings.len()));
            Ok(())
        },
    )?;
    let ops = measured.samples_ns.len();
    Ok(make_record(
        scenario,
        "register_ms",
        "builtin-rust-pack",
        &measured.samples_ns,
        &measured.alloc,
        ops,
    ))
}

const INDEX_VOCAB: [&str; 10] = [
    "main", "lib", "config", "mod", "util", "parser", "index", "search", "buffer", "token",
];
const QUICK_OPEN_QUERIES: [&str; 5] = ["main rs", "config", "mod", "lib", "readme"];

fn home_cache_dir() -> PathBuf {
    match std::env::var_os("HOME") {
        Some(home) if !home.is_empty() => PathBuf::from(home).join("cache"),
        _ => std::env::temp_dir(),
    }
}

/// Generated index fixture tree with 'file_count' files. The
/// production 100k tree lives under '$HOME/cache/w6-bench-fixtures' and is
/// reused when its '.complete-<n>' marker is present (built once per
/// process on a cold cache); tiny trees live under the temp dir (TMPDIR).
fn ensure_index_tree(file_count: usize) -> Result<PathBuf, String> {
    let root = if file_count >= 100_000 {
        home_cache_dir()
            .join("w6-bench-fixtures")
            .join(format!("index-{file_count}-tree"))
    } else {
        std::env::temp_dir().join(format!(
            "scode-bench-index-{file_count}-tree-{}",
            std::process::id()
        ))
    };
    let marker = root.join(format!(".complete-{file_count}"));
    if marker.is_file() {
        return Ok(root);
    }
    for i in 0..file_count {
        let dir = root.join(format!("pkg{}/mod{}", i / 1000, (i / 100) % 10));
        std::fs::create_dir_all(&dir)
            .map_err(|e| format!("index fixture: create {}: {e}", dir.display()))?;
        let within = i % 100;
        let name = if within == 42 {
            "README.md".to_string()
        } else {
            format!("{}_module_{within}.rs", INDEX_VOCAB[i % INDEX_VOCAB.len()])
        };
        std::fs::write(dir.join(name), "// fixture\n")
            .map_err(|e| format!("index fixture: write in {}: {e}", dir.display()))?;
    }
    std::fs::create_dir_all(&root)
        .map_err(|e| format!("index fixture: create {}: {e}", root.display()))?;
    std::fs::write(&marker, format!("{file_count}\n"))
        .map_err(|e| format!("index fixture: write marker: {e}"))?;
    Ok(root)
}

fn fresh_index_storage(tree: &Path) -> StoragePaths {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let n = COUNTER.fetch_add(1, Ordering::Relaxed);
    let stem = tree
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| "index".to_string());
    let parent = tree.parent().map(Path::to_path_buf).unwrap_or_default();
    StoragePaths::new(parent.join(format!("{stem}-storage-{}-{n}", std::process::id())))
}

fn open_index(
    tree: &Path,
    storage: &StoragePaths,
    scenario: &str,
) -> Result<Box<dyn FileIndex>, String> {
    let (index, _engine) = scode_index::open_best(tree, storage)
        .map_err(|e| format!("{scenario}: open_best failed: {e}"))?;
    Ok(index)
}

fn wait_index_ready(
    index: &dyn FileIndex,
    scenario: &str,
) -> Result<scode_index::IndexStats, String> {
    let stats = index
        .wait_ready(Duration::from_secs(120))
        .map_err(|e| format!("{scenario}: wait_ready failed: {e}"))?;
    if !stats.complete {
        return Err(format!(
            "{scenario}: index scan incomplete after wait ({} files)",
            stats.files
        ));
    }
    if stats.files == 0 {
        return Err(format!("{scenario}: index reports no files"));
    }
    Ok(stats)
}

fn remove_index_storage(storage: &StoragePaths) {
    let _ = std::fs::remove_dir_all(storage.root());
}

fn index_fixture_name(file_count: usize) -> String {
    format!("generated-{file_count}-file-tree-cached")
}

fn index_warm_record(tree: &Path, scale: &ScenarioScale) -> Result<BenchRecord, String> {
    let scenario = "index_100k_warm";
    // One untimed warmup open (also warms the OS file cache).
    {
        let storage = fresh_index_storage(tree);
        let index = open_index(tree, &storage, scenario)?;
        wait_index_ready(&*index, scenario)?;
        drop(index);
        remove_index_storage(&storage);
    }
    let mut samples_ns = Vec::with_capacity(scale.samples);
    let mut alloc = AllocDelta::default();
    for _ in 0..scale.samples {
        let storage = fresh_index_storage(tree);
        let (result, ns, delta) = timed_segment(|| {
            let index = open_index(tree, &storage, scenario)?;
            let stats = wait_index_ready(&*index, scenario)?;
            std::hint::black_box(stats.files);
            drop(index);
            Ok::<(), String>(())
        });
        result?;
        add_alloc_delta(&mut alloc, delta);
        samples_ns.push(ns);
        remove_index_storage(&storage);
    }
    let fixture = index_fixture_name(scale.index_files);
    let ops = samples_ns.len();
    Ok(make_record(
        scenario,
        "index_ms",
        &fixture,
        &samples_ns,
        &alloc,
        ops,
    ))
}

fn quick_open_record(tree: &Path, scale: &ScenarioScale) -> Result<BenchRecord, String> {
    let scenario = "quick_open_100k";
    let storage = fresh_index_storage(tree);
    let index = open_index(tree, &storage, scenario)?;
    wait_index_ready(&*index, scenario)?;
    // Untimed warmup over every query; also proves the fixture
    // names actually match something before timing.
    let mut any_hits = false;
    for query in QUICK_OPEN_QUERIES {
        let hits = index
            .search_paths(query, 50)
            .map_err(|e| format!("{scenario}: warmup search {query:?} failed: {e}"))?;
        any_hits |= !hits.is_empty();
        std::hint::black_box(hits.len());
    }
    if !any_hits {
        return Err(format!(
            "{scenario}: no quick-open query matched the fixture tree"
        ));
    }
    let mut samples_ns = Vec::with_capacity(scale.quick_open_queries);
    let mut alloc = AllocDelta::default();
    for i in 0..scale.quick_open_queries {
        let query = QUICK_OPEN_QUERIES[i % QUICK_OPEN_QUERIES.len()];
        let (result, ns, delta) = timed_segment(|| {
            let hits = index
                .search_paths(query, 50)
                .map_err(|e| format!("{scenario}: search {query:?} failed: {e}"))?;
            Ok::<usize, String>(hits.len())
        });
        let hits = result?;
        std::hint::black_box(hits);
        add_alloc_delta(&mut alloc, delta);
        samples_ns.push(ns);
    }
    drop(index);
    remove_index_storage(&storage);
    let fixture = index_fixture_name(scale.index_files);
    let ops = samples_ns.len();
    Ok(make_record(
        scenario,
        "quick_open_ms",
        &fixture,
        &samples_ns,
        &alloc,
        ops,
    ))
}

fn workspace_save_record(scale: &ScenarioScale) -> Result<BenchRecord, String> {
    use scode_workspace::FileSystem as _;
    let scenario = "workspace_save_1mb";
    let dir = if scale.workspace_save_bytes >= 1024 * 1024 {
        home_cache_dir().join("w6-bench-fixtures/workspace-save")
    } else {
        std::env::temp_dir().join(format!("scode-bench-workspace-save-{}", std::process::id()))
    };
    std::fs::create_dir_all(&dir)
        .map_err(|e| format!("{scenario}: create {}: {e}", dir.display()))?;
    let path = dir.join("save.bin");
    let fs = scode_workspace::LocalFs::with_trash_root(dir.join("trash"));
    let bytes = sized_code(scale.workspace_save_bytes).into_bytes();
    let expected_len = u64::try_from(bytes.len()).unwrap_or(u64::MAX);
    let measured = measure_fallible(warmup_reps(scale.samples), scale.samples, || {
        let report = fs
            .write_atomic(
                &path,
                &bytes,
                scode_workspace::WriteOptions::new(scode_workspace::FsyncPolicy::FileDir),
            )
            .map_err(|e| format!("{scenario}: write_atomic failed: {e}"))?;
        if report.bytes_written != expected_len {
            return Err(format!(
                "{scenario}: wrote {} bytes, expected {expected_len}",
                report.bytes_written
            ));
        }
        std::hint::black_box(report.bytes_written);
        Ok(())
    })?;
    let on_disk = std::fs::metadata(&path)
        .map_err(|e| format!("{scenario}: stat {}: {e}", path.display()))?
        .len();
    if on_disk != expected_len {
        return Err(format!(
            "{scenario}: on-disk size {on_disk}, expected {expected_len}"
        ));
    }
    let fixture = format!("filler-{}-bytes", bytes.len());
    let ops = measured.samples_ns.len();
    Ok(make_record(
        scenario,
        "save_ms",
        &fixture,
        &measured.samples_ns,
        &measured.alloc,
        ops,
    ))
}

fn workspace_detect_record(scale: &ScenarioScale) -> Result<BenchRecord, String> {
    let scenario = "workspace_detect_encoding_1mb";
    let text = sized_code(scale.detect_bytes);
    let utf8 = text.as_bytes().to_vec();
    let utf16le = utf16le_bytes(&text, scale.detect_bytes);
    if scode_workspace::detect(&utf8) != scode_workspace::Encoding::Utf8 {
        return Err(format!("{scenario}: UTF-8 fixture not detected as UTF-8"));
    }
    if scode_workspace::detect(&utf16le) != scode_workspace::Encoding::Utf16Le {
        return Err(format!(
            "{scenario}: UTF-16LE fixture not detected as UTF-16LE"
        ));
    }
    let fixtures: [&[u8]; 2] = [&utf8, &utf16le];
    let mut next = 0usize;
    let measured = measure_fallible(warmup_reps(scale.samples), scale.samples, || {
        let bytes = fixtures[next % fixtures.len()];
        next += 1;
        std::hint::black_box(scode_workspace::detect(bytes));
        Ok(())
    })?;
    let fixture = format!("{}b-utf8+utf16le", scale.detect_bytes);
    let ops = measured.samples_ns.len();
    Ok(make_record(
        scenario,
        "detect_ms",
        &fixture,
        &measured.samples_ns,
        &measured.alloc,
        ops,
    ))
}

const LSP_REQUEST_PAYLOAD: &[u8] = br#"{"jsonrpc":"2.0","id":7,"method":"textDocument/completion","params":{"textDocument":{"uri":"file:///x.rs"},"position":{"line":0,"character":1}}}"#;
const LSP_REPLY_PAYLOAD: &[u8] =
    br#"{"jsonrpc":"2.0","id":7,"result":[{"label":"mock_item","kind":6}]}"#;

/// Client overhead per request against an in-process scripted
/// peer: encode the request frame, encode the scripted reply
/// frame, and decode the reply body (JSON parse), mirroring the
/// scode-lsp Divan bench minus its framed reader. The reader
/// (CappedLspReader::next_frame) needs a tokio AsyncBufRead
/// and Client::start needs a tokio runtime handle; this
/// harness may not add a tokio dependency (brief scope), so
/// header parsing is the one excluded step (see report).
fn lsp_overhead_record(scale: &ScenarioScale) -> Result<BenchRecord, String> {
    let scenario = "lsp_client_overhead";
    let measured = measure_fallible(warmup_reps(scale.samples), scale.samples, || {
        let mut framed = Vec::with_capacity(512);
        scode_lsp::transport::encode_frame(LSP_REQUEST_PAYLOAD, &mut framed);
        let mut reply_framed = Vec::with_capacity(512);
        scode_lsp::transport::encode_frame(LSP_REPLY_PAYLOAD, &mut reply_framed);
        let value: serde_json::Value = serde_json::from_slice(LSP_REPLY_PAYLOAD)
            .map_err(|e| format!("{scenario}: mock reply decode failed: {e}"))?;
        if value.get("id").and_then(serde_json::Value::as_i64) != Some(7) {
            return Err(format!("{scenario}: mock reply id mismatch"));
        }
        std::hint::black_box((framed.len(), reply_framed.len(), value.get("id").cloned()));
        Ok(())
    })?;
    let ops = measured.samples_ns.len();
    Ok(make_record(
        scenario,
        "overhead_ms",
        "mock-completion-reply-in-process",
        &measured.samples_ns,
        &measured.alloc,
        ops,
    ))
}

fn lsp_diagnostics_record(scale: &ScenarioScale) -> Result<BenchRecord, String> {
    let scenario = "lsp_diagnostics_5k";
    let mut json = String::from("{\"uri\":\"file:///fixture.rs\",\"version\":3,\"diagnostics\":[");
    for i in 0..scale.diagnostics_count {
        if i > 0 {
            json.push(',');
        }
        json.push_str(&format!(
            "{{\"range\":{{\"start\":{{\"line\":{i},\"character\":0}},\"end\":{{\"line\":{i},\"character\":4}}}},\"severity\":2,\"message\":\"warning number {i}\",\"source\":\"bench\"}}"
        ));
    }
    json.push_str("]}");
    // 4-byte lines: scode-lsp drops server ranges that do not map onto the
    // document (W7 M1), so the fixture must carry real character columns.
    let diag_text = "xxxx\n".repeat(scale.diagnostics_count.max(1));
    let coords = scode_doc::DocCoords::new(&diag_text);
    let measured = measure_fallible(warmup_reps(scale.samples), scale.samples, || {
        let params = scode_lsp::features::parse_publish_diagnostics(json.as_bytes())
            .map_err(|e| format!("{scenario}: parse_publish_diagnostics failed: {e}"))?;
        let out = scode_lsp::features::convert_diagnostics(
            &params,
            Some(&coords),
            scode_lsp::PositionEncoding::Utf8,
        );
        if out.len() != scale.diagnostics_count {
            return Err(format!(
                "{scenario}: converted {} diagnostics, expected {}",
                out.len(),
                scale.diagnostics_count
            ));
        }
        std::hint::black_box(out.len());
        Ok(())
    })?;
    let fixture = format!("{}-json-diagnostics", scale.diagnostics_count);
    let ops = measured.samples_ns.len();
    Ok(make_record(
        scenario,
        "diagnostics_ms",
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
        "syntax_initial_highlight_1k" => {
            let text = rust_lines(scale.syntax_lines);
            Ok(vec![syntax_highlight_record(&text, scale)?])
        }
        "syntax_reparse_1char_1k" => {
            let text = rust_lines(scale.syntax_lines);
            Ok(vec![syntax_reparse_record(&text, scale)?])
        }
        "syntax_register_pack" => Ok(vec![syntax_register_record(scale)?]),
        "index_100k_warm" => {
            let tree = ensure_index_tree(scale.index_files)?;
            Ok(vec![index_warm_record(&tree, scale)?])
        }
        "quick_open_100k" => {
            let tree = ensure_index_tree(scale.index_files)?;
            Ok(vec![quick_open_record(&tree, scale)?])
        }
        "workspace_save_1mb" => Ok(vec![workspace_save_record(scale)?]),
        "workspace_detect_encoding_1mb" => Ok(vec![workspace_detect_record(scale)?]),
        "lsp_client_overhead" => Ok(vec![lsp_overhead_record(scale)?]),
        "lsp_diagnostics_5k" => Ok(vec![lsp_diagnostics_record(scale)?]),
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
        assert_eq!(scale.syntax_lines, 1_000);
        assert!(scale.reparse_edits >= 300, "reparse edits");
        assert_eq!(scale.index_files, 100_000);
        assert!(scale.quick_open_queries >= 30, "quick-open queries");
        assert_eq!(scale.workspace_save_bytes, 1024 * 1024);
        assert_eq!(scale.detect_bytes, 1024 * 1024);
        assert_eq!(scale.diagnostics_count, 5_000);
    }

    #[test]
    fn tiny_scale_runs_every_scenario() {
        let scale = ScenarioScale::tiny();
        let records = run_scenarios(ALL_SCENARIOS, &scale).expect("tiny scenarios run");
        // 17 canonical scenarios; observe_typing_large yields 2 records.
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
    fn w6_scenarios_tiny_shapes() {
        let scale = ScenarioScale::tiny();
        let names = [
            "syntax_initial_highlight_1k",
            "syntax_reparse_1char_1k",
            "syntax_register_pack",
            "index_100k_warm",
            "quick_open_100k",
            "workspace_save_1mb",
            "workspace_detect_encoding_1mb",
            "lsp_client_overhead",
            "lsp_diagnostics_5k",
        ];
        let records = run_scenarios(&names, &scale).expect("tiny w6 scenarios run");
        assert_eq!(records.len(), names.len());
        let expected: [(&str, usize); 9] = [
            ("highlight_ms", scale.samples),
            ("reparse_ms", scale.reparse_edits),
            ("register_ms", scale.samples),
            ("index_ms", scale.samples),
            ("quick_open_ms", scale.quick_open_queries),
            ("save_ms", scale.samples),
            ("detect_ms", scale.samples),
            ("overhead_ms", scale.samples),
            ("diagnostics_ms", scale.samples),
        ];
        for (record, (metric, samples)) in records.iter().zip(expected) {
            assert_eq!(record.metric, metric, "{record:?}");
            assert_eq!(record.samples.len(), samples, "{record:?}");
            assert!(record.samples.iter().all(|v| v.is_finite() && *v >= 0.0));
        }
        // Index fixtures are marked cached in the fixture name.
        assert!(records[3].fixture.contains("cached"), "{records:?}");
        assert!(records[4].fixture.contains("cached"), "{records:?}");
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
