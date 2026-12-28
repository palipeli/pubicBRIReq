#!/usr/bin/env python3
"""Charts comparing two builds: CPU and memory of the tab in Chromium.

    python3 tests/build-compare-charts.py RUNS_DIR [OUT_DIR]

RUNS_DIR holds, per build (old, new) and round, `cpu-BUILD-N.json` (tab-usage.py --out,
--warm 60 --only graph,nofft,live,hidden,surround) and `mem-BUILD-N.log` (tab-memory.py
--generate --no-gc). Run the builds in turn, never at the same time.
"""
import glob, json, os, re, statistics, sys
import matplotlib
matplotlib.use("Agg")
import matplotlib.pyplot as plt
from matplotlib.patches import Rectangle

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
BG, TEXT, MUTED, GRID = "#0b1220", "#e2e8f0", "#cbd5e1", "#334155"
COLOR = {"new": "#12a594", "old": "#e8630a"}
NAME = {"old": "Previous build (2.4.1, JavaScript page)", "new": "This build (Rust page)"}
plt.rcParams.update({"font.family": "DejaVu Sans", "figure.facecolor": BG, "axes.facecolor": BG, "text.color": TEXT})
runs = sys.argv[1]
out = sys.argv[2] if len(sys.argv) > 2 else os.path.join(ROOT, "test_suite")
usage = {b: [json.load(open(f)) for f in sorted(glob.glob(f"{runs}/cpu-{b}-*.json"))] for b in COLOR}
memory = {b: [dict(re.findall(r'^(.*?): \{"total": (\d+)', open(f).read(), re.M)) for f in sorted(glob.glob(f"{runs}/mem-{b}-*.log"))] for b in COLOR}


def panel(ax, title, rows, fmt):
    """Pairs of bars: the median, with the lowest to the highest run as a line."""
    top = max(max(v) for _, r in rows for v in r.values())
    for y, (label, r) in enumerate(rows):
        for b, off in (("old", -0.17), ("new", 0.17)):
            v, lo, hi = statistics.median(r[b]), min(r[b]), max(r[b])
            ax.barh(y + off, v, height=0.29, color=COLOR[b], zorder=2)
            ax.plot([lo, hi], [y + off] * 2, color=TEXT, lw=1.2, zorder=3)
            ax.text(max(v, hi) + top * 0.015, y + off, fmt(v), va="center", fontsize=10, color=TEXT)
        a, c = (statistics.median(r[b]) for b in ("old", "new"))
        ax.text(top * 1.3, y, f"{100 * (c / a - 1):+.0f}%".replace("-", "\u2212"), va="center", ha="right", fontsize=12.5, fontweight="bold")
        ax.text(-top * 0.02, y, label, va="center", ha="right", fontsize=10.5, color=MUTED)
    ax.set_xlim(0, top * 1.3); ax.set_ylim(len(rows) - 0.5, -0.5)
    ax.set_xticks([]); ax.set_yticks([])
    for side in ("top", "right", "bottom"):
        ax.spines[side].set_visible(False)
    ax.spines["left"].set_color(GRID)
    ax.set_title(title, loc="left", fontsize=11.5, color=TEXT, pad=8)


def figure(name, title, subtitle, panels, foot, height, grid):
    fig, axes = plt.subplots(*grid, figsize=(12, height), dpi=160, squeeze=False,
                             gridspec_kw={"height_ratios": [len(p[1]) for p in panels]} if grid[0] > 1 else None)
    at = lambda inches: 1 - inches / height
    for ax, p in zip(axes.flat, panels):
        panel(ax, *p)
    fig.text(0.03, at(0.42), title, fontsize=17, fontweight="bold")
    fig.text(0.03, at(0.72), subtitle, fontsize=10.5, color=MUTED)
    for x, b in ((0.03, "old"), (0.40, "new")):
        fig.patches.append(Rectangle((x, at(1.07)), 0.011, 0.13 / height, transform=fig.transFigure, color=COLOR[b]))
        fig.text(x + 0.017, at(1.06), NAME[b], fontsize=10.5)
    fig.text(0.03, 0.16 / height, foot, fontsize=8.8, color="#94a3b8", linespacing=1.5)
    fig.subplots_adjust(left=0.19, right=0.97, top=at(1.62), bottom=0.72 / height, wspace=0.42, hspace=0.35)
    fig.savefig(os.path.join(out, name)); plt.close(fig)


use = lambda mode, key: {b: [r[mode][key] for r in usage[b]] for b in COLOR}
mem = lambda stage: {b: [float(r[stage]) for r in memory[b]] for b in COLOR}
MODES = [("graph", "Live, graph and\nspectrum"), ("nofft", "Live, graph without\nspectrum"), ("live", "Live tab"),
         ("hidden", "Live, tab hidden"), ("surround", "Live through\nVirtual Surround")]
WHERE = "Apple M1, 8 GB, headless Chromium 161, 48 kHz, same preset and BRIR. Builds run in turn, one at a time."
figure("perf-cpu-previous-vs-rust.png", "CPU of the tab: previous build vs this build",
       "Lower is better. Bars are medians of 3 rounds, lines the lowest to the highest round.",
       [("CPU, % of one core", [(l, use(m, "cpu")) for m, l in MODES], lambda v: f"{v:.1f}"),
        ("Processor cycles, millions per second", [(l, use(m, "Mcycles/s")) for m, l in MODES], lambda v: f"{v:.0f}")],
       WHERE + "\nCPU % also moves with the core and clock macOS picks; cycles are the steadier measure. Measured from a minute after the start, when Chrome has finished compiling.",
       6.6, (1, 2))
figure("perf-memory-previous-vs-rust.png", "Memory of the tab: previous build vs this build",
       "Lower is better. Bars are medians of 3 rounds, lines the lowest to the highest round.",
       [("Tab memory (footprint), MB", [
           ("App loaded", mem("loaded")), ("Live input", mem("live")), ("Live through\nVirtual Surround", use("surround", "footprintMB")),
           ("After generating\n3 BRIRs", mem("three BRIRs generated")), ("Idle, after\nthe release", mem("idle, everything released"))], lambda v: f"{v:.0f}"),
        ("JavaScript heap, MB (part of the above)", [("After Virtual\nSurround", {b: [r["pageEnd"]["jsHeapMB"] for r in usage[b]] for b in COLOR})], lambda v: f"{v:.1f}")],
       WHERE + "\nMeasured without forcing a garbage collection. The idle release after a generation is sped up from 2 minutes to 9 seconds.",
       8.0, (2, 1))
