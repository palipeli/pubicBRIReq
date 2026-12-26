#!/usr/bin/env python3
"""Render the README performance charts from the benchmark JSON files.

Inputs (written by the two bench scripts):
  tests/readme-ash-bench.json   -> media/readme/perf-vs-ash-toolset.png
  tests/readme-dsp-bench.json   -> media/readme/perf-dsp-briq-vs-effetune.png
"""
import json, os, statistics
import matplotlib
matplotlib.use("Agg")
import matplotlib.pyplot as plt

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
BG = "#0b1220"
GRID = "#253045"
TEXT = "#e2e8f0"
MUTED = "#cbd5e1"
ORANGE = "#f59e0b"
CYAN = "#22d3ee"
PURPLE = "#a78bfa"

plt.rcParams.update({
    "font.family": "DejaVu Sans",
    "figure.facecolor": BG,
    "axes.facecolor": BG,
    "savefig.facecolor": BG,
    "text.color": TEXT,
    "axes.labelcolor": MUTED,
    "xtick.color": MUTED,
    "ytick.color": MUTED,
    "axes.edgecolor": "#334155",
})


def style_axes(ax):
    ax.spines["top"].set_visible(False)
    ax.spines["right"].set_visible(False)
    ax.grid(axis="y", color=GRID, linewidth=0.8, alpha=0.9)
    ax.set_axisbelow(True)
    ax.tick_params(length=0, labelsize=10)


def grouped_chart(labels, a_vals, b_vals, a_label, b_label, title, ylabel,
                  out_path, fmt, ratio_fn, footnote=None):
    fig, ax = plt.subplots(figsize=(10, 4.2), dpi=150)
    n = len(labels)
    xs = list(range(n))
    w = 0.38
    ax.bar([x - w / 2 for x in xs], a_vals, width=w, color=ORANGE, label=a_label)
    ax.bar([x + w / 2 for x in xs], b_vals, width=w, color=CYAN, label=b_label)
    ymax = max(max(a_vals), max(b_vals))
    for x, a, b in zip(xs, a_vals, b_vals):
        ax.text(x - w / 2, a + ymax * 0.015, fmt(a), ha="center", va="bottom",
                color=MUTED, fontsize=9.5)
        ax.text(x + w / 2, b + ymax * 0.015, fmt(b), ha="center", va="bottom",
                color=MUTED, fontsize=9.5)
        ax.text(x, max(a, b) + ymax * 0.10, ratio_fn(a, b), ha="center", va="bottom",
                color=PURPLE, fontsize=12, fontweight="bold")
    ax.set_xticks(xs)
    ax.set_xticklabels(labels, fontsize=10)
    ax.set_ylabel(ylabel, fontsize=11)
    ax.set_ylim(0, ymax * 1.23)
    style_axes(ax)
    ax.set_title(title, color=TEXT, fontsize=12.5, pad=12, loc="left")
    leg = ax.legend(loc="upper left", frameon=False, fontsize=10,
                    bbox_to_anchor=(0.0, 0.98), handlelength=1.4)
    for t in leg.get_texts():
        t.set_color(MUTED)
    if footnote:
        fig.text(0.075, 0.018, footnote, color="#94a3b8", fontsize=8.2, linespacing=1.4)
    fig.subplots_adjust(left=0.075, right=0.985, top=0.86, bottom=0.21 if footnote else 0.14)
    fig.savefig(out_path, dpi=150)
    plt.close(fig)


def render_ash():
    data = json.load(open(os.path.join(ROOT, "tests", "readme-ash-bench.json")))
    labels = [c["label"] for c in data["configs"]]
    keys = [c["key"] for c in data["configs"]]
    up = [statistics.median(data["upstream"][k]) for k in keys]
    br = [statistics.median(data["browser"][k]["times"]) for k in keys]
    out = os.path.join(ROOT, "media", "readme", "perf-vs-ash-toolset.png")
    env = data.get("env", {})
    gpu = env.get("webgpu")
    footnote = (f"Apple M1, {env.get('browser', 'headless Chromium')}; medians of {env.get('reps', 5)} "
                "warm runs, each rebuilding the HRIR grid and room. Lower is better.")
    grouped_chart(
        labels, up, br,
        "ASH-Toolset (upstream, Python)",
        "MyBRIR (Rust/WASM + WebGPU, browser)" if gpu else "MyBRIR (Rust/WASM, browser)",
        "BRIR synthesis speed: ASH-Toolset vs MyBRIR  (SADIE-KEMAR, same settings, same machine)",
        "BRIR synthesis time (seconds, lower is better)",
        out,
        lambda v: f"{v:.2f}s",
        lambda a, b: f"{a / b:.1f}× faster",
        footnote=footnote,
    )
    ratios = [a / b for a, b in zip(up, br)]
    print("ASH medians upstream:", [round(v, 3) for v in up])
    print("ASH medians browser: ", [round(v, 3) for v in br])
    print("ASH ratios:          ", [round(v, 2) for v in ratios])


def render_dsp():
    data = json.load(open(os.path.join(ROOT, "tests", "readme-dsp-bench.json")))
    briq = data["briq"]
    eff = data["effetune"]
    groups = [
        ("Full chain", "full"),
        ("IR only\nlatency 1024", "ir"),
        ("IR only\nlatency 0", "ir_l0"),
        ("PEQ only\n(4 × 15 band)", "peq"),
        ("Node create\n(per build)", "create"),
    ]
    labels = [g[0] for g in groups]
    a_vals, b_vals = [], []
    for _, key in groups:
        if key == "create":
            a_vals.append(eff["workloads"]["full"]["createMsMedian"])
            b_vals.append(briq["workloads"]["full"]["createMsMedian"])
        else:
            a_vals.append(eff["workloads"][key]["renderMsMedian"])
            b_vals.append(briq["workloads"][key]["renderMsMedian"])

    b_bytes = briq["artifacts"]["vendor/briq/briq-simd.wasm"]["bytes"]
    b_compile = briq["artifacts"]["vendor/briq/briq-simd.wasm"]["compileMs"]
    e_art = eff["artifacts"]["vendor/@effetune/dsp/dist/assets/effetune-dsp.simd.wasm"]
    footnote = (f"WASM binary: briq {b_bytes / 1e6:.1f} MB (compile {b_compile:.1f} ms) vs "
                f"EffeTune {e_art['bytes'] / 1e6:.1f} MB (compile {e_art['compileMs']:.1f} ms).\n"
                "Lower is better; factory preset + reference BRIR, 5 s stereo render, 5-rep medians.")

    def ratio(a, b):
        r = a / b
        if r >= 1.05:
            return f"{r:.1f}× faster"
        if r <= 0.95:
            return f"{r:.2f}×"
        return "parity"

    out = os.path.join(ROOT, "media", "readme", "perf-dsp-briq-vs-effetune.png")
    grouped_chart(
        labels, a_vals, b_vals,
        "EffeTune (upstream SIMD WASM)", "briq (Rust/WASM)",
        "DSP efficiency: EffeTune vs briq  (same preset, same BRIR, same machine)",
        "Time (milliseconds, lower is better)",
        out,
        lambda v: f"{v:.0f} ms" if v >= 10 else f"{v:.1f} ms",
        ratio,
        footnote=footnote,
    )
    print("DSP EffeTune:", [round(v, 2) for v in a_vals])
    print("DSP briq:    ", [round(v, 2) for v in b_vals])
    print("DSP ratios:  ", [round(a / b, 2) for a, b in zip(a_vals, b_vals)])


if __name__ == "__main__":
    render_ash()
    render_dsp()
