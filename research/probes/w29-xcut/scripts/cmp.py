#!/usr/bin/env python3
"""Compare scode-bench --json records across experiments (W29 xcut).
usage: cmp.py base:1,2 fat:1,2 v3:1,2 ...   (first = reference)
Prints p50 per run, the geometric-mean-free per-row ratio (exp mean p50 / ref mean p50),
p95 per run, and the 18-row verdicts. Reads runs/<exp>-<n>.json."""
import json, sys, os, statistics

RUNS = os.path.expanduser("~/cache/w29-xcut/runs")

def load(exp, n):
    with open(f"{RUNS}/{exp}-{n}.json") as f:
        return json.load(f)

def key(r):
    return (r["scenario"], r["fixture"], r["metric"])

exps = []
for a in sys.argv[1:]:
    name, runs = a.split(":")
    exps.append((name, [int(x) for x in runs.split(",")]))

data = {}
order = []
for name, runs in exps:
    for n in runs:
        recs = load(name, n)
        for r in recs:
            k = key(r)
            if k not in order:
                order.append(k)
            data.setdefault((name, n), {})[k] = r

ref = exps[0]
print(f"{'row':<58} " + " ".join(f"{e+'-'+str(n):>12}" for e, _ in exps for n in _))
ratios = {}
ratios_min = {}
for k in order:
    label = f"{k[0]}/{k[2].replace('_ms','')}" + (f"[{k[1].split('-')[-2]}]" if k[0] == "observe_typing_large" else "")
    cells = []
    ref_p50 = statistics.mean(data[(ref[0], n)][k]["p50"] for n in ref[1])
    for e, runs in exps:
        for n in runs:
            cells.append(data[(e, n)][k]["p50"])
    line = f"{label:<58} " + " ".join(f"{c:>12.4f}" for c in cells)
    rr = []
    rr_min = []
    ref_min = min(data[(ref[0], n)][k]["p50"] for n in ref[1])
    for e, runs in exps:
        p = statistics.mean(data[(e, n)][k]["p50"] for n in runs)
        rr.append(p / ref_p50 if ref_p50 > 0 else float("nan"))
        pm = min(data[(e, n)][k]["p50"] for n in runs)
        rr_min.append(pm / ref_min if ref_min > 0 else float("nan"))
    ratios_ref = ref[0]
    line += "   mean " + " ".join(f"{x:>6.3f}" for x in rr) + "   min " + " ".join(f"{x:>6.3f}" for x in rr_min)
    print(line)
    ratios[k] = rr
    ratios_min[k] = rr_min

print()
print("p95 (ms):")
print(f"{'row':<58} " + " ".join(f"{e+'-'+str(n):>12}" for e, _ in exps for n in _))
for k in order:
    label = f"{k[0]}/{k[2].replace('_ms','')}" + (f"[{k[1].split('-')[-2]}]" if k[0] == "observe_typing_large" else "")
    cells = [data[(e, n)][k]["p95"] for e, _ in exps for n in _]
    print(f"{label:<58} " + " ".join(f"{c:>12.4f}" for c in cells))

print()
print("allocs/op and bytes/op identical across all runs:", all(
    (round(data[(e, n)][k]["allocs_per_op"], 2), round(data[(e, n)][k]["bytes_per_op"], 1)) ==
    (round(data[(ref[0], ref[1][0])][k]["allocs_per_op"], 2), round(data[(ref[0], ref[1][0])][k]["bytes_per_op"], 1))
    for k in order for e, _ in exps for n in _))

# summary: per experiment, count rows within +-3% / faster / slower than ref (mean p50)
print()
for i, (e, runs) in enumerate(exps):
    if i == 0:
        continue
    faster = sum(1 for k in order if ratios[k][i] < 0.97)
    slower = sum(1 for k in order if ratios[k][i] > 1.03)
    same = len(order) - faster - slower
    # geometric mean of ratios over compute-bound rows (exclude index/save/quick_open I/O rows)
    io_rows = {"index_100k_warm", "quick_open_100k", "workspace_save_1mb", "workspace_detect_encoding_1mb"}
    gm = [ratios_min[k][i] for k in order if k[0] not in io_rows and data[(e, runs[0])][k]["p50"] > 0.0005]
    gmean = statistics.geometric_mean(gm) if gm else float("nan")
    print(f"{e}: faster(<-3%)={faster} same={same} slower(>3%)={slower} of {len(order)} (mean-based); geomean of MIN-of-rounds ratios over {len(gm)} non-I/O rows with p50>0.5us = {gmean:.3f}")
