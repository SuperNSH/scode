#!/usr/bin/env python3
"""Emit the full 18-row tables for research/probes/w29-xcut/results.md from runs/*.json."""
import json, os, statistics

RUNS = os.path.expanduser("~/cache/w29-xcut/runs")
def load(stem):
    with open(f"{RUNS}/{stem}.json") as f:
        return json.load(f)

BUDGET = {
    ("diff_256kb_scattered", "diff_ms"): 5.0, ("diff_10mb", "diff_ms"): 5.0,
    ("observe_typing_10k_lines", "observe_to_delta_ms"): 2.0,
    ("syntax_initial_highlight_1k", "highlight_ms"): 30.0, ("syntax_reparse_1char_1k", "reparse_ms"): 8.0,
    ("syntax_register_pack", "register_ms"): 5.0, ("index_100k_warm", "index_ms"): 2000.0,
    ("quick_open_100k", "quick_open_ms"): 50.0, ("workspace_save_1mb", "save_ms"): 20.0,
    ("workspace_detect_encoding_1mb", "detect_ms"): 2.0, ("lsp_client_overhead", "overhead_ms"): 5.0,
    ("lsp_diagnostics_5k", "diagnostics_ms"): 20.0,
}
BUDGET_SRC = {
    "diff_256kb_scattered": "tasks/M1.md M1-03", "diff_10mb": "PRD 040 §8",
    "observe_typing_10k_lines": "PRD 030 §5 (v0 gate)", "syntax_initial_highlight_1k": "PRD 050 §8",
    "syntax_reparse_1char_1k": "PRD 100 §2", "syntax_register_pack": "PRD 050 §8",
    "index_100k_warm": "PRD 090 §13", "quick_open_100k": "PRD 100 §2", "workspace_save_1mb": "PRD 090 §13",
    "workspace_detect_encoding_1mb": "PRD 090 §13", "lsp_client_overhead": "PRD 060 §9", "lsp_diagnostics_5k": "PRD 100 §2",
}
HOT = {
    "observe_typing_10k_lines": "ShadowDoc::observe (scode-doc/src/shadow.rs:1124)", "observe_typing_large": "ShadowDoc::observe (scode-doc/src/shadow.rs:1124)",
    "diff_256kb_scattered": "diff_ropes (scode-doc/src/diff.rs:1820)", "diff_10mb": "tier3_cdc_diff (scode-doc/src/diff.rs:1656)",
    "diff_single_line_5mb": "tier3_cdc_diff (scode-doc/src/diff.rs:1656)", "coords_batch_5k": "batch_byte_to_line_col (scode-doc/src/coords.rs:2319)",
    "apply_local_echo_reconcile": "apply_local (scode-doc/src/shadow.rs:1149) + observe (:1124)", "snapshot_10mb": "ShadowDoc::snapshot (scode-doc/src/shadow.rs:1330)",
    "syntax_initial_highlight_1k": "Document::open (scode-syntax/src/document.rs:867) + highlight (:1123)",
    "syntax_reparse_1char_1k": "Document::reparse (scode-syntax/src/document.rs:947)", "syntax_register_pack": "Pack::compile (scode-syntax/src/pack.rs:193) + Registry::register (:339)",
    "index_100k_warm": "scode_index::open_best (scode-index/src/lib.rs:354) + wait_ready", "quick_open_100k": "FffIndex::search_paths (scode-index/src/fff_engine.rs:765)",
    "workspace_save_1mb": "LocalFs::write_atomic (scode-workspace/src/fs.rs:202)", "workspace_detect_encoding_1mb": "scode_workspace::detect (scode-workspace/src/encoding.rs:807)",
    "lsp_client_overhead": "encode_frame (scode-lsp/src/transport.rs:337) + serde_json", "lsp_diagnostics_5k": "parse_publish_diagnostics (scode-lsp/src/features.rs:145) + convert_diagnostics (:98)",
}

base = [load("base-1"), load("base-2")]
il = {v: [load(f"il-{v}-{r}") for r in (1, 2, 3)] for v in ("base", "fat", "v3", "pgo", "abort")}
runs = {v: [load(f"{v}-{n}") for n in (1, 2)] for v in ("base", "fat", "v3", "pgo", "abort")}

def label(r):
    s = r["scenario"]
    if s == "observe_typing_large":
        return f"{s} [{r['fixture'].split('-')[-2]} B]"
    return s

print("## Table 1 — baseline (lto=thin, codegen-units=1, default target-cpu): p50/p95/allocs/bytes per row\n")
print("Both runs via `cargo run --release -p scode-bench -- --all --audit`; load 5.1–6.7 (run 1), 5.5 (run 2).\n")
print("| scenario | hot fn (file) | p50 r1/r2 (ms) | p95 r1/r2 (ms) | allocs/op | bytes/op | budget p95 (source) | verdict |")
print("|---|---|---:|---:|---:|---:|---|---|")
for i in range(18):
    r1, r2 = base[0][i], base[1][i]
    b = BUDGET.get((r1["scenario"], r1["metric"]))
    bs = f"{b:.2f} ({BUDGET_SRC[r1['scenario']]})" if b else "—"
    v = "PASS" if (b is None or max(r1["p95"], r2["p95"]) <= b) else ("FAIL" if b else "NO-BUDGET")
    print(f"| {label(r1)} | {HOT[r1['scenario']]} | {r1['p50']:.4f} / {r2['p50']:.4f} | {r1['p95']:.4f} / {r2['p95']:.4f} | {r1['allocs_per_op']:.2f} | {r1['bytes_per_op']:.0f} | {bs} | {v} |")

print("\n## Table 2 — build-profile experiments: p50 (ms) run 1 / run 2 (A-A-B-B, each via `cargo run`)\n")
print("Load (1-min) at run start: base 5.14/5.49; fat 5.07/5.49→8.65; v3 4.80/4.80→5.35; pgo 5.78/5.78; abort 9.4/9.4.\n")
print("| scenario | base | lto=fat | target-cpu=x86-64-v3 | PGO (trained on --all) | panic=abort |")
print("|---|---:|---:|---:|---:|---:|")
for i in range(18):
    cells = []
    for v in ("base", "fat", "v3", "pgo", "abort"):
        cells.append(f"{runs[v][0][i]['p50']:.4f} / {runs[v][1][i]['p50']:.4f}")
    print(f"| {label(base[0][i])} | " + " | ".join(cells) + " |")

print("\n## Table 3 — interleaved re-runs of the saved binaries (A-B-A-B, 3 rounds each, load 6.3–11.7): min-of-3 p50 (ms) and ratio vs base min-of-3\n")
print("| scenario | base min | fat min (ratio) | v3 min (ratio) | pgo min (ratio) | abort min (ratio) |")
print("|---|---:|---:|---:|---:|---:|")
gm = {v: [] for v in ("fat", "v3", "pgo", "abort")}
IO = {"index_100k_warm", "quick_open_100k", "workspace_save_1mb", "workspace_detect_encoding_1mb"}
for i in range(18):
    bmin = min(r[i]["p50"] for r in il["base"])
    cells = []
    for v in ("fat", "v3", "pgo", "abort"):
        m = min(r[i]["p50"] for r in il[v])
        ratio = m / bmin if bmin > 0 else float("nan")
        if base[0][i]["scenario"] not in IO and bmin > 0.0005:
            gm[v].append(ratio)
        cells.append(f"{m:.4f} ({ratio:.3f})")
    print(f"| {label(base[0][i])} | {bmin:.4f} | " + " | ".join(cells) + " |")
print()
for v in gm:
    print(f"- geomean of min-of-3 ratios, {v}: {statistics.geometric_mean(gm[v]):.3f} over {len(gm[v])} non-I/O rows with base p50 > 0.5 µs")
