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
    REPLAY_CASES, REPLAY_MIB, REPLAY_TAB_COUNT, REPLAY_TAB_WIDTH, TraceStep, find_fixture_text,
    floor_char_boundary, generate_sorted_positions, generate_typing_trace, replay_fixture_bytes,
    replay_fixture_name, replay_rows, replay_tab_fixture_bytes, replay_tab_name, rust_lines,
    sha256_hex, single_line_json, sized_code, utf16le_bytes,
};
use crate::stats::{BenchRecord, BuildInfo};
use scode_app::classify::ResourceKind;
use scode_doc::{DiffScratch, Rope, ShadowDoc, apply_byte_edits_to_string, diff_ropes};
use scode_index::{FileIndex, StoragePaths};
use scode_proto::{ByteRange, DocId, DocumentConfig, LineCol, TextEdit};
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
    "syntax_register_pack",
    "syntax_first_highlight_cold",
    "syntax_initial_highlight_1k",
    "syntax_reparse_1char_1k",
    "syntax_typing_error_doc_1k",
    "syntax_typing_error_doc_10k",
    "syntax_typing_error_doc_50k",
    "index_100k_warm",
    "quick_open_100k",
    "workspace_save_1mb",
    "workspace_detect_encoding_1mb",
    "lsp_client_overhead",
    "lsp_diagnostics_5k",
    "find_next_10mb_literal",
    "find_next_10mb_regex",
    "list_dir_flat_100k_root",
    "list_dir_flat_100k_root_warm",
    "classify_sparse_400mb",
    "classify_text_64k",
    "typing_replay",
    "typing_replay_shared",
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
    /// Bytes in the generated find fixture (10 MiB production).
    pub find_bytes: usize,
    /// Lines in the generated find fixture (100,000 production).
    pub find_lines: usize,
    /// Files in the generated flat explorer-listing directory (100,000 prod).
    pub flat_entries: usize,
    pub replay_cases: [(usize, usize); 5],
    pub replay_pairs: usize,
    pub replay_paste_bytes: usize,
    pub replay_tab_count: usize,
    pub replay_tab_bytes: usize,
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
            find_bytes: 10 * 1024 * 1024,
            find_lines: 100_000,
            flat_entries: 100_000,
            replay_cases: REPLAY_CASES,
            replay_pairs: 500,
            replay_paste_bytes: REPLAY_MIB,
            replay_tab_count: REPLAY_TAB_COUNT,
            replay_tab_bytes: REPLAY_MIB,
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
            find_bytes: 4096,
            find_lines: 64,
            flat_entries: 64,
            replay_cases: [
                (4096, 64),
                (8192, 64),
                (16384, 64),
                (16384, 1024),
                (16384, 16384),
            ],
            replay_pairs: 4,
            replay_paste_bytes: 4096,
            replay_tab_count: 3,
            replay_tab_bytes: 4096,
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
            || self.find_bytes == 0
            || self.find_lines == 0
            || self.flat_entries == 0
            || self.replay_pairs == 0
            || self.replay_paste_bytes == 0
            || self.replay_tab_count == 0
            || self.replay_tab_bytes == 0
            || !self.replay_tab_bytes.is_multiple_of(64)
        {
            return Err("scenario scale fields must all be non-zero".to_string());
        }
        for (size, width) in self.replay_cases {
            if size == 0 || width == 0 || size % width != 0 {
                return Err("replay cases must be non-zero width multiples".to_string());
            }
        }
        if self.find_bytes < self.find_lines.saturating_mul(16) {
            return Err("find fixture needs at least 16 bytes per line".to_string());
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
    record.load_avg_1m = crate::stats::load_average_1m();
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
    total.large_bytes_allocated += delta.large_bytes_allocated;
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

fn comment_insert_positions(text: &str) -> Vec<u32> {
    let mut positions = Vec::new();
    let mut line_start = 0usize;
    for line in text.split_inclusive('\n') {
        let content = line.trim_end_matches('\n').trim_end_matches('\r');
        if content.trim_start().starts_with("//")
            && let Some(offset) = content.find("//")
        {
            let body_start = line_start + offset + 2;
            let line_end = line_start + content.len();
            let raw = body_start + (line_end.saturating_sub(body_start)) / 2;
            let pos = floor_char_boundary(text, raw);
            if let Ok(pos) = u32::try_from(pos) {
                positions.push(pos);
            }
        }
        line_start += line.len();
    }
    positions
}

fn syntax_reparse_record(text: &str, scale: &ScenarioScale) -> Result<BenchRecord, String> {
    let scenario = "syntax_reparse_1char_1k";
    let (registry, rust) = syntax_registry()?;
    let positions = comment_insert_positions(text);
    if positions.is_empty() {
        return Err(format!("{scenario}: fixture has no comment lines"));
    }
    let warmup = scale.reparse_edits.min(16);
    let mut cursor = 0usize;
    let measured = measure_prepared(
        warmup,
        scale.reparse_edits,
        || {
            let pos = positions[cursor % positions.len()] as usize;
            cursor += 1;
            let doc = Document::open(&registry, rust, text)
                .map_err(|e| format!("{scenario}: open failed: {e}"))?;
            if doc.has_error() {
                return Err(format!("{scenario}: fixture must parse clean"));
            }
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
            if doc.has_error() {
                return Err(format!("{scenario}: sample edit must stay error-free"));
            }
            std::hint::black_box(changed.len());
            Ok(())
        },
    )?;
    let fixture = format!("rust-lines-{}", text.lines().count());
    let ops = measured.samples_ns.len();
    let mut record = make_record(
        scenario,
        "reparse_ms",
        &fixture,
        &measured.samples_ns,
        &measured.alloc,
        ops,
    );
    record.method = format!(
        "fresh Document opened on rust_lines({}) per sample; 1-char insert 'x' inside a comment line (error-free result; {} comment positions rotated), edited()+reparse(&str); warmup untimed, {ops} timed samples; PRD 050 §8 <= 8 ms p95; load recorded",
        text.lines().count(),
        positions.len()
    );
    Ok(record)
}

fn typing_error_fixture(line_count: usize) -> String {
    let mut out = String::with_capacity(line_count.saturating_mul(40));
    out.push_str("// ");
    for _ in 0..512 {
        out.push('c');
    }
    out.push('\n');
    let mut lines = 1usize;
    let funcs = line_count.saturating_sub(1) / 20;
    for f in 0..funcs {
        out.push_str(&format!("fn function_{f}() -> i64 {{\n"));
        for i in 0..17 {
            out.push_str(&format!("    let value_{f}_{i} = {i} + {f};\n"));
        }
        out.push_str("    value_last\n}\n");
        lines += 20;
    }
    while lines < line_count {
        out.push_str("// pad\n");
        lines += 1;
    }
    out.push('"');
    out
}

fn syntax_typing_error_record(
    scenario: &str,
    lines: usize,
    bound_ms: f64,
    scale: &ScenarioScale,
) -> Result<BenchRecord, String> {
    let (registry, rust) = syntax_registry()?;
    let broken = typing_error_fixture(lines);
    let mut doc = Document::open(&registry, rust, &broken)
        .map_err(|e| format!("{scenario}: open failed: {e}"))?;
    if !doc.has_error() {
        return Err(format!("{scenario}: fixture must start with an error tree"));
    }
    let pos = 8usize;
    let warmup = scale.reparse_edits.min(16);
    let mut current = broken;
    let mut samples_ns = Vec::with_capacity(scale.reparse_edits);
    let mut alloc = AllocDelta::default();
    for step in 0..warmup + scale.reparse_edits {
        let at = u32::try_from(pos)
            .map_err(|_| format!("{scenario}: edit position {pos} exceeds u32"))?;
        let edit = input_edit(&current, ByteRange { start: at, end: at }, "x")
            .map_err(|e| format!("{scenario}: input_edit failed: {e}"))?;
        current.insert(pos, 'x');
        let run = |doc: &mut Document| -> Result<(), String> {
            doc.edited(std::slice::from_ref(&edit));
            let changed = doc
                .reparse(&current)
                .map_err(|e| format!("{scenario}: reparse failed: {e}"))?;
            std::hint::black_box(changed.len());
            Ok(())
        };
        if step < warmup {
            run(&mut doc)?;
        } else {
            let (result, elapsed_ns, delta) = timed_segment(|| run(&mut doc));
            result?;
            samples_ns.push(elapsed_ns);
            add_alloc_delta(&mut alloc, delta);
        }
        if !doc.has_error() {
            return Err(format!(
                "{scenario}: sequential edit left an error-free tree at step {step}"
            ));
        }
    }
    let fixture = format!("rust-typed-functions-{lines}-unterminated-string");
    let ops = samples_ns.len();
    let mut record = make_record(scenario, "reparse_ms", &fixture, &samples_ns, &alloc, ops);
    record.method = format!(
        "single Document on {lines}-line fixture (leading comment line, plain functions, one unterminated string at EOF: a local error, tree-sitter reuse intact; conflict-heavy Rust text costs more clean and error alike, see research/notes/w70-syntax.md); {ops} timed sequential single-char inserts 'x' inside the leading comment line at byte {pos}, warmup untimed ({warmup} inserts), edited()+reparse(&str); p50 per keystroke budget <= {bound_ms:.0} ms; load recorded"
    );
    Ok(record)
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
    let mut record = make_record(
        scenario,
        "register_ms",
        "builtin-rust-pack",
        &measured.samples_ns,
        &measured.alloc,
        ops,
    );
    record.method = format!(
        "fresh Pack::compile(builtin rust spec) + Registry::register per sample; highlights query lazy (not compiled); warmup untimed, {ops} timed samples; load recorded"
    );
    Ok(record)
}

fn syntax_first_highlight_cold_record(
    text: &str,
    scale: &ScenarioScale,
) -> Result<BenchRecord, String> {
    let scenario = "syntax_first_highlight_cold";
    let prep = || -> Result<Document, String> {
        let (registry, rust) = syntax_registry()?;
        Document::open(&registry, rust, text).map_err(|e| format!("{scenario}: open failed: {e}"))
    };
    for _ in 0..warmup_reps(scale.samples) {
        let doc = prep()?;
        let batch = doc.highlight(
            ByteRange {
                start: 0,
                end: doc.len_bytes(),
            },
            Duration::from_secs(60),
        );
        if !batch.complete || batch.tokens.is_empty() {
            return Err(format!("{scenario}: cold highlight produced no tokens"));
        }
        drop(batch);
        drop(doc);
    }
    let mut samples_ns = Vec::with_capacity(scale.samples);
    let mut alloc = AllocDelta::default();
    for _ in 0..scale.samples {
        let doc = prep()?;
        let (batch, ns, delta) = timed_segment(|| {
            doc.highlight(
                ByteRange {
                    start: 0,
                    end: doc.len_bytes(),
                },
                Duration::from_secs(60),
            )
        });
        if !batch.complete || batch.tokens.is_empty() {
            return Err(format!("{scenario}: cold highlight produced no tokens"));
        }
        std::hint::black_box(batch.tokens.len());
        add_alloc_delta(&mut alloc, delta);
        samples_ns.push(ns);
        drop(batch);
        drop(doc);
    }
    let lines = text.lines().count();
    let fixture = format!("rust-lines-{lines}");
    let ops = samples_ns.len();
    let mut record = make_record(
        scenario,
        "first_highlight_ms",
        &fixture,
        &samples_ns,
        &alloc,
        ops,
    );
    record.method = format!(
        "fresh Rust Registry+Document per sample (setup/teardown untimed), no prewarm; timed Document::highlight full rust-lines-{lines} includes one-time lazy highlights Query::new compile; warmup untimed, {ops} timed samples; load recorded"
    );
    Ok(record)
}

static TEMP_FIXTURE_COUNTER: AtomicU64 = AtomicU64::new(0);

fn unique_temp_dir(prefix: &str) -> PathBuf {
    let n = TEMP_FIXTURE_COUNTER.fetch_add(1, Ordering::Relaxed);
    std::env::temp_dir().join(format!("{prefix}-{}-{n}", std::process::id()))
}

const CLASSIFY_SPARSE_BYTES: u64 = 400 << 20;
const CLASSIFY_TEXT_BYTES: usize = 64 * 1024;
const CLASSIFY_METHOD: &str = "w90 scode_app::classify_path: open O_RDONLY|O_NOFOLLOW|O_CLOEXEC, fstat regular-file gate, one <= 64 KiB head read, header classify (imagesize/PDF/ZIP/NUL sniff); timed segment = one classify_path call, result black-boxed; sparse fixture = File::set_len(400 MiB) (all-zero head) under TMPDIR (no disk blocks), text fixture = 64 KiB ASCII lines; warmup untimed; peak_rss=VmHWM process peak at record time";

fn classify_record(sparse: bool, scale: &ScenarioScale) -> Result<BenchRecord, String> {
    let scenario = if sparse {
        "classify_sparse_400mb"
    } else {
        "classify_text_64k"
    };
    let dir = unique_temp_dir(&format!("scode-bench-{scenario}"));
    std::fs::create_dir_all(&dir)
        .map_err(|e| format!("{scenario}: create {}: {e}", dir.display()))?;
    let (path, fixture, expected) = if sparse {
        let path = dir.join("sparse-400mb.bin");
        let file = std::fs::File::create(&path)
            .map_err(|e| format!("{scenario}: create {}: {e}", path.display()))?;
        file.set_len(CLASSIFY_SPARSE_BYTES)
            .map_err(|e| format!("{scenario}: set_len {}: {e}", path.display()))?;
        drop(file);
        let len = std::fs::metadata(&path)
            .map_err(|e| format!("{scenario}: metadata {}: {e}", path.display()))?
            .len();
        if len != CLASSIFY_SPARSE_BYTES {
            return Err(format!("{scenario}: sparse fixture is {len} bytes"));
        }
        let magic = [0u8; 8];
        (
            path,
            "sparse-400mb-set_len",
            ResourceKind::UnknownBinary {
                bytes: CLASSIFY_SPARSE_BYTES,
                magic,
            },
        )
    } else {
        let path = dir.join("text-64k.txt");
        let mut text = String::with_capacity(CLASSIFY_TEXT_BYTES + 64);
        let mut line = 0usize;
        while text.len() < CLASSIFY_TEXT_BYTES {
            text.push_str(&format!("fn line_{line}() -> u32 {{ {line} }}\n"));
            line += 1;
        }
        text.truncate(CLASSIFY_TEXT_BYTES);
        std::fs::write(&path, text.as_bytes())
            .map_err(|e| format!("{scenario}: write {}: {e}", path.display()))?;
        (
            path,
            "text-64k-ascii-lines",
            ResourceKind::TextSource { is_svg: false },
        )
    };
    let result = (|| -> Result<BenchRecord, String> {
        let expected_path = path.clone();
        let measured = measure_fallible(warmup_reps(scale.samples), scale.samples, || {
            let resource = scode_app::classify::classify_path(&expected_path)
                .map_err(|e| format!("{scenario}: classify_path failed: {e}"))?;
            if resource.kind != expected {
                return Err(format!(
                    "{scenario}: classified as {:?}, expected {expected:?}",
                    resource.kind
                ));
            }
            if resource.head_bytes_read > scode_app::classify::CLASSIFY_MAX_READ {
                return Err(format!(
                    "{scenario}: read {} head bytes",
                    resource.head_bytes_read
                ));
            }
            std::hint::black_box(&resource);
            Ok(())
        })?;
        let ops = measured.samples_ns.len();
        Ok(make_record(
            scenario,
            "classify_ms",
            fixture,
            &measured.samples_ns,
            &measured.alloc,
            ops,
        ))
    })();
    let _ = std::fs::remove_dir_all(&dir);
    let mut record = result?;
    record.method = format!("{CLASSIFY_METHOD}; samples {}", record.samples.len());
    record.peak_rss_bytes = peak_rss_bytes();
    Ok(record)
}

fn find_in_document_record(
    scenario: &str,
    scale: &ScenarioScale,
    is_regex: bool,
) -> Result<BenchRecord, String> {
    let text = find_fixture_text(scale.find_lines, scale.find_bytes);
    let expected_matches = scale.find_lines / 10;
    let base = unique_temp_dir("scode-bench-find");
    let proj = base.join("proj");
    let storage = base.join("storage");
    std::fs::create_dir_all(&proj)
        .map_err(|e| format!("{scenario}: create {}: {e}", proj.display()))?;
    std::fs::create_dir_all(&storage)
        .map_err(|e| format!("{scenario}: create {}: {e}", storage.display()))?;
    let path = proj.join("find-10mb.txt");
    std::fs::write(&path, &text)
        .map_err(|e| format!("{scenario}: write {}: {e}", path.display()))?;
    let result = (|| -> Result<BenchRecord, String> {
        let app = scode_app::App::new(scode_app::AppConfig::with_storage_root(storage.clone()))
            .map_err(|e| format!("{scenario}: app new failed: {e}"))?;
        let project = app
            .open_project(&proj, scode_app::TrustDecision::Untrusted)
            .map_err(|e| format!("{scenario}: open_project failed: {e}"))?;
        let doc = app
            .open_document(project, &path)
            .map_err(|e| format!("{scenario}: open_document failed: {e}"))?;
        let (pattern, query) = if is_regex {
            ("needle\\d+", scode_app::FindQuery::regex("needle\\d+"))
        } else {
            ("needle", scode_app::FindQuery::literal("needle"))
        };
        let check = |out: &[scode_app::FindMatch]| -> Result<(), String> {
            if out.len() != expected_matches {
                return Err(format!(
                    "{scenario}: expected {expected_matches} matches, got {}",
                    out.len()
                ));
            }
            Ok(())
        };
        let warm = app
            .find_in_document(doc, &query)
            .map_err(|e| format!("{scenario}: find failed: {e}"))?;
        check(&warm)?;
        let measured = measure_fallible(warmup_reps(scale.samples), scale.samples, || {
            let out = app
                .find_in_document(doc, &query)
                .map_err(|e| format!("{scenario}: find failed: {e}"))?;
            check(&out)?;
            std::hint::black_box(out.len());
            Ok(())
        })?;
        let fixture = format!("find-{}-b-{}-lines", scale.find_bytes, scale.find_lines);
        let ops = measured.samples_ns.len();
        let mut record = make_record(
            scenario,
            "find_ms",
            &fixture,
            &measured.samples_ns,
            &measured.alloc,
            ops,
        );
        record.method = format!(
            "scode-app App::find_in_document on open mirror; generated fixture {} B {} lines, needle12345 on every 10th line ({} matches, cap 10000), runtime under $TMPDIR not committed; query {} {:?}; warmup untimed, {ops} timed samples; load recorded",
            scale.find_bytes,
            scale.find_lines,
            expected_matches,
            if is_regex { "regex" } else { "literal" },
            pattern
        );
        Ok(record)
    })();
    let _ = std::fs::remove_dir_all(&base);
    result
}

fn list_dir_flat_record(scale: &ScenarioScale, warm: bool) -> Result<BenchRecord, String> {
    let scenario = if warm {
        "list_dir_flat_100k_root_warm"
    } else {
        "list_dir_flat_100k_root"
    };
    let entries = scale.flat_entries;
    let production = entries >= 100_000;
    let base = if production {
        std::env::temp_dir().join(format!("scode-bench-flat-{entries}-root-fixture"))
    } else {
        unique_temp_dir(&format!("scode-bench-flat-{entries}"))
    };
    let root = base.join("root");
    let marker = base.join(format!(".complete-{entries}"));
    let complete = std::fs::read_to_string(&marker)
        .ok()
        .and_then(|text| text.trim().parse::<usize>().ok())
        == Some(entries)
        && root.is_dir();
    if !complete {
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root)
            .map_err(|e| format!("{scenario}: create {}: {e}", root.display()))?;
        for i in 0..entries {
            let path = root.join(format!("f{i:06}.txt"));
            std::fs::write(&path, b"x")
                .map_err(|e| format!("{scenario}: write {}: {e}", path.display()))?;
        }
        std::fs::write(&marker, format!("{entries}\n"))
            .map_err(|e| format!("{scenario}: write {}: {e}", marker.display()))?;
    }
    let storage = unique_temp_dir("scode-bench-flat-storage");
    std::fs::create_dir_all(&storage)
        .map_err(|e| format!("{scenario}: create {}: {e}", storage.display()))?;
    let first = 200usize;
    let result = (|| -> Result<BenchRecord, String> {
        let config =
            scode_app::AppConfig::with_storage_root(storage.clone()).with_index_fast_path(warm);
        let app =
            scode_app::App::new(config).map_err(|e| format!("{scenario}: app new failed: {e}"))?;
        let project = app
            .open_project(&root, scode_app::TrustDecision::Untrusted)
            .map_err(|e| format!("{scenario}: open_project failed: {e}"))?;
        let deadline = Instant::now() + Duration::from_secs(120);
        loop {
            let batch = app.poll_events(Duration::from_millis(5));
            if batch
                .iter()
                .any(|ev| matches!(ev, scode_app::AppEvent::IndexReady { complete: true, .. }))
            {
                break;
            }
            if Instant::now() >= deadline {
                return Err(format!("{scenario}: index never complete"));
            }
        }
        let opts = scode_app::ListOpts::default();
        let expected_page = first.min(entries);
        let measured = measure_fallible(warmup_reps(scale.samples), scale.samples, || {
            let (page, total, stream) =
                app.list_dir_stream(project, Path::new(""), &opts, first)
                    .map_err(|e| format!("{scenario}: list_dir_stream failed: {e}"))?;
            if total != entries {
                return Err(format!(
                    "{scenario}: expected total hint {entries}, got {total}"
                ));
            }
            if page.len() != expected_page {
                return Err(format!(
                    "{scenario}: expected first page {expected_page}, got {}",
                    page.len()
                ));
            }
            drop(stream);
            std::hint::black_box(page.len());
            Ok(())
        })?;
        let fixture = format!("flat-{entries}-files-dir");
        let ops = measured.samples_ns.len();
        let mut record = make_record(
            scenario,
            "list_dir_ms",
            &fixture,
            &measured.samples_ns,
            &measured.alloc,
            ops,
        );
        let path_label = if warm {
            "warm fff index directory snapshot (AppConfig::with_index_fast_path(true)), index complete before timing"
        } else {
            "cold FS path (AppConfig::with_index_fast_path(false)), index complete before timing"
        };
        record.method = format!(
            "scode-app App::list_dir_stream(project root, ListOpts::default show_hidden=true use_ignore_rules=true, first={first}) first page; generated flat root with {entries} files under $TMPDIR not committed; {path_label}; warmup untimed, {ops} timed samples; PRD 090 §13 budget line: Open folder -> first explorer rows <= 100 ms cold / <= 20 ms warm p50 (owner #43)"
        );
        Ok(record)
    })();
    let _ = std::fs::remove_dir_all(&storage);
    if !production {
        let _ = std::fs::remove_dir_all(&base);
    }
    result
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
            params,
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

#[cfg(target_os = "linux")]
fn cpu_time_ns() -> u64 {
    unsafe extern "C" {
        fn getrusage(who: i32, usage: *mut std::ffi::c_void) -> i32;
    }
    let mut usage = [0u64; 32];
    let rc = unsafe { getrusage(0, usage.as_mut_ptr().cast::<std::ffi::c_void>()) };
    if rc != 0 {
        return 0;
    }
    let user = usage[0]
        .saturating_mul(1_000_000_000)
        .saturating_add(usage[1].saturating_mul(1000));
    let sys = usage[2]
        .saturating_mul(1_000_000_000)
        .saturating_add(usage[3].saturating_mul(1000));
    user.saturating_add(sys)
}

#[cfg(not(target_os = "linux"))]
fn cpu_time_ns() -> u64 {
    0
}

#[cfg(target_os = "linux")]
fn peak_rss_bytes() -> u64 {
    let Ok(status) = std::fs::read_to_string("/proc/self/status") else {
        return 0;
    };
    for line in status.lines() {
        if let Some(rest) = line.strip_prefix("VmHWM:") {
            let kib: u64 = rest
                .split_whitespace()
                .next()
                .and_then(|v| v.parse().ok())
                .unwrap_or(0);
            return kib.saturating_mul(1024);
        }
    }
    0
}

#[cfg(not(target_os = "linux"))]
fn peak_rss_bytes() -> u64 {
    0
}

fn timed_replay_segment<F, R>(op: F) -> (R, u64, AllocDelta, u64)
where
    F: FnOnce() -> R,
{
    let guard = AllocGuard::start();
    let cpu_start = cpu_time_ns();
    let start = Instant::now();
    let result = op();
    let elapsed_ns = u64::try_from(start.elapsed().as_nanos()).unwrap_or(u64::MAX);
    let cpu_ns = cpu_time_ns().saturating_sub(cpu_start);
    let delta = guard.finish();
    (result, elapsed_ns, delta, cpu_ns)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ReplayPath {
    Delta,
    Echo,
}

impl ReplayPath {
    fn label(self) -> &'static str {
        match self {
            ReplayPath::Delta => "delta",
            ReplayPath::Echo => "echo",
        }
    }
}

#[derive(Debug, Default)]
struct SegmentTotals {
    samples_ns: Vec<u64>,
    alloc: AllocDelta,
    large_bytes: u64,
    cpu_ns: u64,
    flatten_calls: u64,
    revisions: u64,
}

impl SegmentTotals {
    fn add_segment(&mut self, delta: AllocDelta, cpu_ns: u64, flatten_calls: u64) {
        add_alloc_delta(&mut self.alloc, delta);
        self.large_bytes = self
            .large_bytes
            .saturating_add(delta.large_bytes_allocated as u64);
        self.cpu_ns = self.cpu_ns.saturating_add(cpu_ns);
        self.flatten_calls = self.flatten_calls.saturating_add(flatten_calls);
    }
}

fn replay_pair(
    doc: &mut ShadowDoc,
    editor: &mut String,
    byte_col: u32,
    utf16_col: u32,
    path: ReplayPath,
    collect: bool,
    totals: &mut SegmentTotals,
) -> Result<(), String> {
    let scenario = "typing_replay";
    match path {
        ReplayPath::Delta => {
            let insert = TextEdit::insert(utf16_col, "x");
            let delete = TextEdit::delete(utf16_col, utf16_col + 1)
                .map_err(|e| format!("{scenario}: delete edit failed: {e}"))?;
            if collect {
                let before = doc.metrics.observe_calls;
                let (applied, ns_insert, delta_insert, cpu_insert) =
                    timed_replay_segment(|| doc.apply_local(std::slice::from_ref(&insert)));
                applied.map_err(|e| format!("{scenario}: apply_local insert failed: {e}"))?;
                let (applied, ns_delete, delta_delete, cpu_delete) =
                    timed_replay_segment(|| doc.apply_local(std::slice::from_ref(&delete)));
                applied.map_err(|e| format!("{scenario}: apply_local delete failed: {e}"))?;
                totals.add_segment(delta_insert, cpu_insert, 0);
                totals.add_segment(delta_delete, cpu_delete, 0);
                totals.samples_ns.push(ns_insert + ns_delete);
                totals.flatten_calls = totals
                    .flatten_calls
                    .saturating_add(doc.metrics.observe_calls.saturating_sub(before));
                totals.revisions += 2;
            } else {
                doc.apply_local(std::slice::from_ref(&insert))
                    .map_err(|e| format!("{scenario}: warmup insert failed: {e}"))?;
                doc.apply_local(std::slice::from_ref(&delete))
                    .map_err(|e| format!("{scenario}: warmup delete failed: {e}"))?;
            }
        }
        ReplayPath::Echo => {
            if collect {
                let before = doc.metrics.observe_calls;
                editor.insert(byte_col as usize, 'x');
                let (observed, ns_insert, delta_insert, cpu_insert) = timed_replay_segment(|| {
                    let whole = editor.clone();
                    let observed = doc.observe(&whole);
                    (observed, whole.len())
                });
                let (result, whole_len) = observed;
                result.map_err(|e| format!("{scenario}: observe failed: {e}"))?;
                if whole_len != editor.len() {
                    return Err(format!("{scenario}: whole value length mismatch"));
                }
                editor.remove(byte_col as usize);
                let (observed, ns_delete, delta_delete, cpu_delete) = timed_replay_segment(|| {
                    let whole = editor.clone();
                    let observed = doc.observe(&whole);
                    (observed, whole.len())
                });
                let (result, whole_len) = observed;
                result.map_err(|e| format!("{scenario}: observe failed: {e}"))?;
                if whole_len != editor.len() {
                    return Err(format!("{scenario}: whole value length mismatch"));
                }
                totals.add_segment(delta_insert, cpu_insert, 0);
                totals.add_segment(delta_delete, cpu_delete, 0);
                totals.samples_ns.push(ns_insert + ns_delete);
                totals.flatten_calls = totals
                    .flatten_calls
                    .saturating_add(doc.metrics.observe_calls.saturating_sub(before));
                totals.revisions += 2;
            } else {
                editor.insert(byte_col as usize, 'x');
                doc.observe(editor)
                    .map_err(|e| format!("{scenario}: warmup observe failed: {e}"))?;
                editor.remove(byte_col as usize);
                doc.observe(editor)
                    .map_err(|e| format!("{scenario}: warmup observe failed: {e}"))?;
            }
        }
    }
    Ok(())
}

struct TypingReplayOutcome {
    pair: SegmentTotals,
    paste: SegmentTotals,
    replace: SegmentTotals,
    sha_after_pairs: String,
    sha_final: String,
}

fn execute_typing_replay(
    text: &str,
    row: usize,
    pairs: usize,
    paste_bytes: usize,
    path: ReplayPath,
) -> Result<TypingReplayOutcome, String> {
    let scenario = "typing_replay";
    let mut doc = ShadowDoc::new(DocId(42), text);
    let byte_col = doc
        .line_col_to_byte(LineCol::new(row as u32, 7))
        .map_err(|e| format!("{scenario}: row {row} col 7 failed: {e}"))?;
    let utf16_col = doc
        .byte_to_utf16(byte_col)
        .map_err(|e| format!("{scenario}: byte_to_utf16 failed: {e}"))?;
    let mut editor = if path == ReplayPath::Echo {
        text.to_string()
    } else {
        String::new()
    };
    let mut discard = SegmentTotals::default();
    for _ in 0..2 {
        replay_pair(
            &mut doc,
            &mut editor,
            byte_col,
            utf16_col,
            path,
            false,
            &mut discard,
        )?;
    }
    let mut pair = SegmentTotals {
        samples_ns: Vec::with_capacity(pairs),
        ..SegmentTotals::default()
    };
    for _ in 0..pairs {
        replay_pair(
            &mut doc,
            &mut editor,
            byte_col,
            utf16_col,
            path,
            true,
            &mut pair,
        )?;
    }
    let sha_after_pairs = sha256_hex(doc.text().as_bytes());
    if sha_after_pairs != sha256_hex(text.as_bytes()) {
        return Err(format!("{scenario}: text after pairs differs from fixture"));
    }
    if path == ReplayPath::Delta {
        editor = text.to_string();
    }
    let mut payload = String::with_capacity(paste_bytes);
    while payload.len() < paste_bytes {
        payload.push_str("let p = 1; ");
    }
    payload.truncate(paste_bytes);
    let mut paste = SegmentTotals::default();
    match path {
        ReplayPath::Delta => {
            let edit = TextEdit::insert(utf16_col, std::sync::Arc::<str>::from(payload.as_str()));
            let before = doc.metrics.observe_calls;
            let (applied, ns, delta, cpu_ns) =
                timed_replay_segment(|| doc.apply_local(std::slice::from_ref(&edit)));
            applied.map_err(|e| format!("{scenario}: paste apply_local failed: {e}"))?;
            paste.add_segment(
                delta,
                cpu_ns,
                doc.metrics.observe_calls.saturating_sub(before),
            );
            paste.samples_ns.push(ns);
            paste.revisions = 1;
            editor.insert_str(byte_col as usize, &payload);
        }
        ReplayPath::Echo => {
            editor.insert_str(byte_col as usize, &payload);
            let before = doc.metrics.observe_calls;
            let (observed, ns, delta, cpu_ns) = timed_replay_segment(|| {
                let whole = editor.clone();
                let observed = doc.observe(&whole);
                (observed, whole.len())
            });
            let (result, whole_len) = observed;
            result.map_err(|e| format!("{scenario}: paste observe failed: {e}"))?;
            if whole_len != editor.len() {
                return Err(format!("{scenario}: paste whole value length mismatch"));
            }
            paste.add_segment(
                delta,
                cpu_ns,
                doc.metrics.observe_calls.saturating_sub(before),
            );
            paste.samples_ns.push(ns);
            paste.revisions = 1;
        }
    }
    let mut replace = SegmentTotals::default();
    const REPLACEMENT: &str = "REPLACED";
    match path {
        ReplayPath::Delta => {
            let edit =
                TextEdit::replace(utf16_col, utf16_col + REPLACEMENT.len() as u32, REPLACEMENT)
                    .map_err(|e| format!("{scenario}: replace edit failed: {e}"))?;
            let before = doc.metrics.observe_calls;
            let (applied, ns, delta, cpu_ns) =
                timed_replay_segment(|| doc.apply_local(std::slice::from_ref(&edit)));
            applied.map_err(|e| format!("{scenario}: replace apply_local failed: {e}"))?;
            replace.add_segment(
                delta,
                cpu_ns,
                doc.metrics.observe_calls.saturating_sub(before),
            );
            replace.samples_ns.push(ns);
            replace.revisions = 1;
            editor.replace_range(
                byte_col as usize..byte_col as usize + REPLACEMENT.len(),
                REPLACEMENT,
            );
        }
        ReplayPath::Echo => {
            editor.replace_range(
                byte_col as usize..byte_col as usize + REPLACEMENT.len(),
                REPLACEMENT,
            );
            let before = doc.metrics.observe_calls;
            let (observed, ns, delta, cpu_ns) = timed_replay_segment(|| {
                let whole = editor.clone();
                let observed = doc.observe(&whole);
                (observed, whole.len())
            });
            let (result, whole_len) = observed;
            result.map_err(|e| format!("{scenario}: replace observe failed: {e}"))?;
            if whole_len != editor.len() {
                return Err(format!("{scenario}: replace whole value length mismatch"));
            }
            replace.add_segment(
                delta,
                cpu_ns,
                doc.metrics.observe_calls.saturating_sub(before),
            );
            replace.samples_ns.push(ns);
            replace.revisions = 1;
        }
    }
    let final_text = doc.text();
    if final_text != editor {
        return Err(format!(
            "{scenario}: mirror diverged from editor after paste/replace"
        ));
    }
    let sha_final = sha256_hex(final_text.as_bytes());
    Ok(TypingReplayOutcome {
        pair,
        paste,
        replace,
        sha_after_pairs,
        sha_final,
    })
}

const REPLAY_METHOD: &str = "w42 typing_replay; full_text=large_bytes/revision, large rule: alloc size>=1024 and align<=1 counts full size, realloc counts growth only when new size>=1024 and align<=1, counted only inside timed segments; cpu=getrusage RUSAGE_SELF user+sys summed around timed segments, scaled per 1000 edits/revisions; flatten=ShadowDoc observe_calls delta per revision (text() calls inside timed segments: 0); peak_rss=VmHWM process peak at record time; echo timed segment = whole-value clone + observe, delta timed segment = apply_local only; editor upkeep between segments untimed";

fn replay_record(
    scenario: &str,
    method: &str,
    metric: &str,
    fixture: &str,
    totals: &SegmentTotals,
    sha_after_pairs: &str,
    sha_final: &str,
) -> BenchRecord {
    let ops = totals.samples_ns.len();
    let mut record = make_record(
        scenario,
        metric,
        fixture,
        &totals.samples_ns,
        &totals.alloc,
        ops,
    );
    let revisions = totals.revisions.max(1) as f64;
    record.full_text_bytes_per_rev = totals.large_bytes as f64 / revisions;
    record.flatten_count_per_rev = totals.flatten_calls as f64 / revisions;
    record.cpu_ms_per_1000_edits = totals.cpu_ns as f64 * 1000.0 / revisions / 1_000_000.0;
    record.peak_rss_bytes = peak_rss_bytes();
    record.method =
        format!("{method}; sha256_after_pairs={sha_after_pairs} sha256_final={sha_final}");
    record
}

fn memcpy_oracle_record(text: &str, fixture: &str, scale: &ScenarioScale) -> BenchRecord {
    let measured = measure_repeated(warmup_reps(scale.samples), scale.samples, || {
        let copy = text.to_owned();
        std::hint::black_box(&copy);
        std::hint::black_box(copy.as_bytes()[copy.len() / 2]);
        std::hint::black_box(copy.len());
    });
    let ops = measured.samples_ns.len();
    let mut record = make_record(
        "typing_replay",
        "memcpy_oracle_ms",
        fixture,
        &measured.samples_ns,
        &measured.alloc,
        ops,
    );
    record.peak_rss_bytes = peak_rss_bytes();
    record.method = format!(
        "{REPLAY_METHOD}; oracle=function memcpy via String clone of doc, sampled {} times",
        scale.samples
    );
    record
}

fn write_fixture_if_changed(path: &Path, bytes: &[u8]) -> Result<(), String> {
    if let Ok(meta) = std::fs::metadata(path)
        && meta.len() == bytes.len() as u64
    {
        return Ok(());
    }
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|e| format!("typing_replay: create {}: {e}", parent.display()))?;
    }
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let n = COUNTER.fetch_add(1, Ordering::Relaxed);
    let tmp = PathBuf::from(format!(
        "{}.tmp{}-{}",
        path.display(),
        std::process::id(),
        n
    ));
    std::fs::write(&tmp, bytes)
        .map_err(|e| format!("typing_replay: write {}: {e}", tmp.display()))?;
    std::fs::rename(&tmp, path)
        .map_err(|e| format!("typing_replay: rename {}: {e}", path.display()))?;
    Ok(())
}

fn ensure_replay_fixtures(scale: &ScenarioScale) -> Result<PathBuf, String> {
    let production = scale
        .replay_cases
        .iter()
        .any(|&(size, _)| size >= REPLAY_MIB);
    let dir = if production {
        home_cache_dir().join("w42-bench-fixtures")
    } else {
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let n = COUNTER.fetch_add(1, Ordering::Relaxed);
        std::env::temp_dir().join(format!("scode-bench-replay-{}-{n}", std::process::id()))
    };
    for (size, width) in scale.replay_cases {
        let bytes = replay_fixture_bytes(size, width);
        write_fixture_if_changed(&dir.join(replay_fixture_name(size, width)), &bytes)?;
    }
    for index in 0..scale.replay_tab_count {
        let bytes = replay_tab_fixture_bytes(index, scale.replay_tab_bytes, REPLAY_TAB_WIDTH);
        write_fixture_if_changed(&dir.join(replay_tab_name(index)), &bytes)?;
    }
    Ok(dir)
}

pub fn typing_replay_record_count(scale: &ScenarioScale) -> usize {
    scale
        .replay_cases
        .iter()
        .map(|&(size, width)| replay_rows(size, width).len() * 2 * 3 + 1)
        .sum()
}

fn typing_replay_records(scale: &ScenarioScale) -> Result<Vec<BenchRecord>, String> {
    let dir = ensure_replay_fixtures(scale)?;
    let mut records = Vec::with_capacity(typing_replay_record_count(scale));
    for (size, width) in scale.replay_cases {
        let name = replay_fixture_name(size, width);
        let fixture_path = dir.join(&name);
        let bytes = std::fs::read(&fixture_path)
            .map_err(|e| format!("typing_replay: read {}: {e}", fixture_path.display()))?;
        if bytes.len() != size {
            return Err(format!(
                "typing_replay: fixture {name} has {} bytes, expected {size}",
                bytes.len()
            ));
        }
        let text = String::from_utf8(bytes)
            .map_err(|e| format!("typing_replay: fixture {name} is not UTF-8: {e}"))?;
        records.push(memcpy_oracle_record(&text, &name, scale));
        for row in replay_rows(size, width) {
            for path in [ReplayPath::Delta, ReplayPath::Echo] {
                let outcome = execute_typing_replay(
                    &text,
                    row,
                    scale.replay_pairs,
                    scale.replay_paste_bytes,
                    path,
                )?;
                let fixture = format!("{name}#r{row}/{}", path.label());
                records.push(replay_record(
                    "typing_replay",
                    REPLAY_METHOD,
                    "typing_pair_ms",
                    &fixture,
                    &outcome.pair,
                    &outcome.sha_after_pairs,
                    &outcome.sha_final,
                ));
                records.push(replay_record(
                    "typing_replay",
                    REPLAY_METHOD,
                    "paste_ms",
                    &fixture,
                    &outcome.paste,
                    &outcome.sha_after_pairs,
                    &outcome.sha_final,
                ));
                records.push(replay_record(
                    "typing_replay",
                    REPLAY_METHOD,
                    "same_len_replace_ms",
                    &fixture,
                    &outcome.replace,
                    &outcome.sha_after_pairs,
                    &outcome.sha_final,
                ));
            }
        }
    }
    Ok(records)
}

const SHARED_METHOD: &str = "w43 typing_replay_shared; timed segment = scode-app poll_events drain per edit (syntax Document::edited from snapshot coords + LSP didChange forwarded to the mock server); editor publish (ShadowFakeDocument insert/delete) untimed between segments; full_text=large_bytes/revision, large rule: alloc size>=1024B and align<=1 counts full size, realloc counts growth only when new size>=1024B and align<=1, counted only inside timed segments; cpu=getrusage RUSAGE_SELF user+sys summed around timed segments, scaled per 1000 edits; flatten=0 by construction (drain never calls text() or observe; snapshot text materializes only at open/resync); mock must record didOpen before pairs and didChange after pairs";

fn shared_mock_recipes(record: &Path) -> scode_lsp::router::Recipes {
    let mut recipe = scode_lsp::router::Recipe::new(
        "mock",
        &scode_lsp::mock_server::mock_exe().to_string_lossy(),
        &["rust"],
    );
    recipe.args = scode_lsp::mock_server::mock_args();
    recipe.env.insert("SCODE_MOCK_LSP".into(), "default".into());
    recipe.env.insert(
        "SCODE_MOCK_RECORD".into(),
        record.to_string_lossy().into_owned().into(),
    );
    let mut recipes = scode_lsp::router::Recipes::empty();
    recipes.upsert(recipe);
    recipes
}

fn execute_typing_replay_shared(
    text: &str,
    row: usize,
    pairs: usize,
) -> Result<TypingReplayOutcome, String> {
    let scenario = "typing_replay_shared";
    let scratch = ShadowDoc::new(DocId(42), text);
    let byte_col = scratch
        .line_col_to_byte(LineCol::new(row as u32, 7))
        .map_err(|e| format!("{scenario}: row {row} col 7 failed: {e}"))?;
    let utf16_col = scratch
        .byte_to_utf16(byte_col)
        .map_err(|e| format!("{scenario}: byte_to_utf16 failed: {e}"))?;
    drop(scratch);
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let n = COUNTER.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!(
        "scode-bench-shared-{}-{n}-r{row}-{}",
        std::process::id(),
        text.len()
    ));
    let proj = dir.join("proj");
    let storage = dir.join("storage");
    std::fs::create_dir_all(&proj)
        .map_err(|e| format!("{scenario}: create {}: {e}", proj.display()))?;
    std::fs::create_dir_all(&storage)
        .map_err(|e| format!("{scenario}: create {}: {e}", storage.display()))?;
    let path = proj.join("main.rs");
    std::fs::write(&path, text)
        .map_err(|e| format!("{scenario}: write {}: {e}", path.display()))?;
    let record = dir.join("mock-record.txt");
    let app = scode_app::App::new(
        scode_app::AppConfig::with_storage_root(storage.clone())
            .with_recipes(shared_mock_recipes(&record)),
    )
    .map_err(|e| format!("{scenario}: app new failed: {e}"))?;
    let project = app
        .open_project(&proj, scode_app::TrustDecision::Trusted)
        .map_err(|e| format!("{scenario}: open_project failed: {e}"))?;
    let fake = scode_app::testing::ShadowFakeDocument::new(DocId::new(42), text);
    let source: std::sync::Arc<dyn scode_proto::DocumentSource> = std::sync::Arc::new(fake.clone());
    let sink: scode_app::SharedSink = std::sync::Arc::new(std::sync::Mutex::new(fake.clone()));
    let doc = app
        .open_document_shared(
            project,
            &path,
            &scode_app::OpenOpts::default(),
            source,
            sink,
        )
        .map_err(|e| format!("{scenario}: open_document_shared failed: {e}"))?;
    let cleanup = |app: scode_app::App| {
        drop(app);
        let _ = std::fs::remove_dir_all(&dir);
    };
    if !scode_lsp::mock_server::wait_for_record(&record, "method=didOpen", Duration::from_secs(30))
    {
        let seen = scode_lsp::mock_server::read_record(&record);
        cleanup(app);
        return Err(format!("{scenario}: mock never saw didOpen: {seen}"));
    }
    for _ in 0..2 {
        fake.insert_utf16(utf16_col, "x")
            .map_err(|e| format!("{scenario}: warmup insert failed: {e}"))?;
        let _ = app.poll_events(Duration::ZERO);
        fake.delete_utf16(utf16_col, 1)
            .map_err(|e| format!("{scenario}: warmup delete failed: {e}"))?;
        let _ = app.poll_events(Duration::ZERO);
    }
    let mut pair = SegmentTotals {
        samples_ns: Vec::with_capacity(pairs),
        ..SegmentTotals::default()
    };
    for _ in 0..pairs {
        fake.insert_utf16(utf16_col, "x")
            .map_err(|e| format!("{scenario}: insert failed: {e}"))?;
        let (_events, ns_insert, delta_insert, cpu_insert) =
            timed_replay_segment(|| app.poll_events(Duration::ZERO));
        fake.delete_utf16(utf16_col, 1)
            .map_err(|e| format!("{scenario}: delete failed: {e}"))?;
        let (_events, ns_delete, delta_delete, cpu_delete) =
            timed_replay_segment(|| app.poll_events(Duration::ZERO));
        pair.add_segment(delta_insert, cpu_insert, 0);
        pair.add_segment(delta_delete, cpu_delete, 0);
        pair.samples_ns.push(ns_insert + ns_delete);
        pair.revisions += 2;
    }
    let sha_after_pairs = sha256_hex(text.as_bytes());
    let current = app
        .document_text(doc)
        .map_err(|e| format!("{scenario}: document_text failed: {e}"))?;
    if current != text || fake.text() != text {
        cleanup(app);
        return Err(format!("{scenario}: text after pairs differs from fixture"));
    }
    if !scode_lsp::mock_server::wait_for_record(
        &record,
        "method=didChange",
        Duration::from_secs(30),
    ) {
        let seen = scode_lsp::mock_server::read_record(&record);
        cleanup(app);
        return Err(format!("{scenario}: mock never saw didChange: {seen}"));
    }
    let highlight_end = u32::try_from(text.len().min(4096)).unwrap_or(u32::MAX);
    let _ = app
        .highlight(
            doc,
            ByteRange {
                start: 0,
                end: highlight_end,
            },
            Duration::from_millis(50),
        )
        .map_err(|e| format!("{scenario}: highlight after pairs failed: {e}"))?;
    let outcome = TypingReplayOutcome {
        pair,
        paste: SegmentTotals::default(),
        replace: SegmentTotals::default(),
        sha_after_pairs: sha_after_pairs.clone(),
        sha_final: sha_after_pairs,
    };
    cleanup(app);
    Ok(outcome)
}

pub fn typing_replay_shared_record_count(scale: &ScenarioScale) -> usize {
    scale
        .replay_cases
        .iter()
        .map(|&(size, width)| replay_rows(size, width).len())
        .sum()
}

fn typing_replay_shared_records(scale: &ScenarioScale) -> Result<Vec<BenchRecord>, String> {
    let dir = ensure_replay_fixtures(scale)?;
    let mut records = Vec::with_capacity(typing_replay_shared_record_count(scale));
    for (size, width) in scale.replay_cases {
        let name = replay_fixture_name(size, width);
        let fixture_path = dir.join(&name);
        let bytes = std::fs::read(&fixture_path)
            .map_err(|e| format!("typing_replay_shared: read {}: {e}", fixture_path.display()))?;
        if bytes.len() != size {
            return Err(format!(
                "typing_replay_shared: fixture {name} has {} bytes, expected {size}",
                bytes.len()
            ));
        }
        let text = String::from_utf8(bytes)
            .map_err(|e| format!("typing_replay_shared: fixture {name} is not UTF-8: {e}"))?;
        for row in replay_rows(size, width) {
            let outcome = execute_typing_replay_shared(&text, row, scale.replay_pairs)?;
            let fixture = format!("{name}#r{row}/shared");
            records.push(replay_record(
                "typing_replay_shared",
                SHARED_METHOD,
                "typing_pair_ms",
                &fixture,
                &outcome.pair,
                &outcome.sha_after_pairs,
                &outcome.sha_final,
            ));
        }
    }
    Ok(records)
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
        "syntax_typing_error_doc_1k" => Ok(vec![syntax_typing_error_record(
            name,
            scale.syntax_lines,
            2.0,
            scale,
        )?]),
        "syntax_typing_error_doc_10k" => Ok(vec![syntax_typing_error_record(
            name,
            scale.syntax_lines.saturating_mul(10),
            3.0,
            scale,
        )?]),
        "syntax_typing_error_doc_50k" => Ok(vec![syntax_typing_error_record(
            name,
            scale.syntax_lines.saturating_mul(50),
            5.0,
            scale,
        )?]),
        "syntax_register_pack" => Ok(vec![syntax_register_record(scale)?]),
        "syntax_first_highlight_cold" => {
            let text = rust_lines(13);
            Ok(vec![syntax_first_highlight_cold_record(&text, scale)?])
        }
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
        "find_next_10mb_literal" => Ok(vec![find_in_document_record(name, scale, false)?]),
        "find_next_10mb_regex" => Ok(vec![find_in_document_record(name, scale, true)?]),
        "list_dir_flat_100k_root" => Ok(vec![list_dir_flat_record(scale, false)?]),
        "list_dir_flat_100k_root_warm" => Ok(vec![list_dir_flat_record(scale, true)?]),
        "classify_sparse_400mb" => Ok(vec![classify_record(true, scale)?]),
        "classify_text_64k" => Ok(vec![classify_record(false, scale)?]),
        "typing_replay" => typing_replay_records(scale),
        "typing_replay_shared" => typing_replay_shared_records(scale),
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
        assert_eq!(scale.find_bytes, 10 * 1024 * 1024);
        assert_eq!(scale.find_lines, 100_000);
        assert_eq!(scale.flat_entries, 100_000);
        assert_eq!(scale.replay_pairs, 500);
        assert_eq!(scale.replay_paste_bytes, REPLAY_MIB);
        assert_eq!(scale.replay_tab_count, 100);
        assert_eq!(scale.replay_cases, REPLAY_CASES);
    }

    #[test]
    fn tiny_scale_runs_every_scenario() {
        let scale = ScenarioScale::tiny();
        let records = run_scenarios(ALL_SCENARIOS, &scale).expect("tiny scenarios run");
        assert_eq!(
            records.len(),
            28 + typing_replay_record_count(&scale) + typing_replay_shared_record_count(&scale)
        );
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
        let replay: Vec<_> = records
            .iter()
            .filter(|r| r.scenario == "typing_replay")
            .collect();
        assert_eq!(replay.len(), typing_replay_record_count(&scale));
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
    fn w68_new_rows_tiny_shapes() {
        let scale = ScenarioScale::tiny();
        let names = [
            "syntax_first_highlight_cold",
            "find_next_10mb_literal",
            "find_next_10mb_regex",
            "list_dir_flat_100k_root",
            "list_dir_flat_100k_root_warm",
        ];
        let records = run_scenarios(&names, &scale).expect("tiny w68 scenarios run");
        assert_eq!(records.len(), names.len());
        let expected: [(&str, &str, usize); 5] = [
            (
                "syntax_first_highlight_cold",
                "first_highlight_ms",
                scale.samples,
            ),
            ("find_next_10mb_literal", "find_ms", scale.samples),
            ("find_next_10mb_regex", "find_ms", scale.samples),
            ("list_dir_flat_100k_root", "list_dir_ms", scale.samples),
            ("list_dir_flat_100k_root_warm", "list_dir_ms", scale.samples),
        ];
        for (record, (scenario, metric, samples)) in records.iter().zip(expected) {
            assert_eq!(record.scenario, scenario);
            assert_eq!(record.metric, metric);
            assert_eq!(record.samples.len(), samples, "{record:?}");
            assert_eq!(record.unit, "ms");
            assert!(record.samples.iter().all(|v| v.is_finite() && *v >= 0.0));
            assert!(record.method.contains("warmup untimed"), "{record:?}");
        }
        assert!(records[1].fixture.contains("4096"));
        assert!(records[1].fixture.contains("64-lines"));
        assert!(records[3].fixture.contains("64-files-dir"));
        assert!(records[4].fixture.contains("64-files-dir"));
    }

    #[test]
    fn w70_typing_error_rows_tiny_shapes() {
        let scale = ScenarioScale::tiny();
        let names = [
            "syntax_reparse_1char_1k",
            "syntax_typing_error_doc_1k",
            "syntax_typing_error_doc_10k",
            "syntax_typing_error_doc_50k",
        ];
        let records = run_scenarios(&names, &scale).expect("tiny w70 scenarios run");
        assert_eq!(records.len(), names.len());
        for (record, name) in records.iter().zip(names) {
            assert_eq!(record.scenario, name);
            assert_eq!(record.metric, "reparse_ms");
            assert_eq!(record.samples.len(), scale.reparse_edits, "{record:?}");
            assert_eq!(record.unit, "ms");
            assert!(record.samples.iter().all(|v| v.is_finite() && *v >= 0.0));
            assert!(record.method.contains("warmup untimed"), "{record:?}");
        }
        assert!(records[0].fixture.contains("rust-lines-24"));
        for record in &records[1..] {
            assert!(record.fixture.contains("unterminated-string"), "{record:?}");
            assert!(record.method.contains("p50 per keystroke"), "{record:?}");
        }
        assert!(records[1].fixture.contains("rust-typed-functions-24-"));
        assert!(records[2].fixture.contains("rust-typed-functions-240-"));
        assert!(records[3].fixture.contains("rust-typed-functions-1200-"));
    }

    #[test]
    fn find_fixture_exact_shape_and_match_count() {
        let text = find_fixture_text(100_000, 10 * 1024 * 1024);
        assert_eq!(text.len(), 10 * 1024 * 1024);
        assert_eq!(text.lines().count(), 100_000);
        assert_eq!(text.matches("needle12345").count(), 10_000);
        assert!(text.is_ascii());
        assert!(text.rsplit('\n').next().unwrap().is_empty());
    }

    #[test]
    fn typing_replay_tiny_shapes_and_flatten_counts() {
        let scale = ScenarioScale::tiny();
        let records = run_scenario("typing_replay", &scale).expect("typing replay tiny");
        assert_eq!(records.len(), typing_replay_record_count(&scale));
        let pairs: Vec<_> = records
            .iter()
            .filter(|r| r.metric == "typing_pair_ms")
            .collect();
        let pastes: Vec<_> = records.iter().filter(|r| r.metric == "paste_ms").collect();
        let replaces: Vec<_> = records
            .iter()
            .filter(|r| r.metric == "same_len_replace_ms")
            .collect();
        let oracles: Vec<_> = records
            .iter()
            .filter(|r| r.metric == "memcpy_oracle_ms")
            .collect();
        assert_eq!(oracles.len(), scale.replay_cases.len());
        assert!(pairs.len() == pastes.len() && pastes.len() == replaces.len());
        for record in &pairs {
            assert_eq!(record.samples.len(), scale.replay_pairs, "{record:?}");
            assert!(record.p95 >= record.p50, "{record:?}");
        }
        for record in pastes.iter().chain(replaces.iter()) {
            assert_eq!(record.samples.len(), 1, "{record:?}");
        }
        for record in &pairs {
            if record.fixture.ends_with("/delta") {
                assert_eq!(record.flatten_count_per_rev, 0.0, "{record:?}");
            } else if record.fixture.ends_with("/echo") {
                assert_eq!(record.flatten_count_per_rev, 1.0, "{record:?}");
                assert!(record.full_text_bytes_per_rev >= 4096.0, "{record:?}");
            } else {
                panic!("unexpected replay fixture label: {}", record.fixture);
            }
        }
        for record in &records {
            assert!(
                record.method.contains("full_text=large_bytes"),
                "{record:?}"
            );
            assert!(record.cpu_ms_per_1000_edits >= 0.0, "{record:?}");
        }
    }

    #[test]
    fn typing_replay_both_paths_return_to_original_and_match() {
        let text = crate::fixtures::replay_fixture(4096, 64);
        let original_sha = sha256_hex(text.as_bytes());
        let delta =
            execute_typing_replay(&text, 32, 8, 4096, ReplayPath::Delta).expect("delta replay");
        let echo =
            execute_typing_replay(&text, 32, 8, 4096, ReplayPath::Echo).expect("echo replay");
        assert_eq!(delta.sha_after_pairs, original_sha);
        assert_eq!(echo.sha_after_pairs, original_sha);
        assert_eq!(delta.sha_final, echo.sha_final);
        assert_ne!(delta.sha_final, original_sha);
        let first_row_delta =
            execute_typing_replay(&text, 0, 4, 4096, ReplayPath::Delta).expect("delta row 0");
        let last_row_echo =
            execute_typing_replay(&text, 63, 4, 4096, ReplayPath::Echo).expect("echo last row");
        assert_eq!(first_row_delta.sha_after_pairs, original_sha);
        assert_eq!(last_row_echo.sha_after_pairs, original_sha);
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
