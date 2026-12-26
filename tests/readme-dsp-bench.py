#!/usr/bin/env python3
"""README DSP efficiency benchmark: latest briq vs EffenTune reference engine.

Runs tests/engine-benchmark.py (factory preset + reference BRIR, 5 s stereo
noise render) in alternating rounds against:
  - the current tree (briq Rust/WASM core, SIMD)
  - the pre-briq reference tree (upstream EffeTune SIMD WASM engine), rebuilt
    from git at --effetune-rev (default b1709da^) in a temp directory

Usage:
  python3 tests/readme-dsp-bench.py --reps 5 \
      --out tests/readme-dsp-bench.json
"""
import argparse, json, os, shutil, statistics, subprocess, sys, tempfile

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))


PRESET = os.path.join(ROOT, "test_suite", "Michelle's RED tuning.effetune_preset")


def merge(rounds):
    """Pools the rounds of one engine and takes medians over all repetitions."""
    out = rounds[0]
    for wid, w in out["workloads"].items():
        w["renderMsAll"] = [t for r in rounds for t in r["workloads"][wid]["renderMsAll"]]
        w["renderMsMedian"] = statistics.median(w["renderMsAll"])
        w["createMsMedian"] = statistics.median(r["workloads"][wid]["createMsMedian"] for r in rounds)
    for url, a in out["artifacts"].items():
        a["compileMs"] = statistics.median(r["artifacts"][url]["compileMs"] for r in rounds)
    return out


def run_bench(root, reps):
    out = tempfile.NamedTemporaryFile(suffix=".json", delete=False)
    out.close()
    try:
        cp = subprocess.run(
            [sys.executable, os.path.join(root, "tests", "engine-benchmark.py"),
             "--reps", str(reps), "--preset", PRESET, "--out", out.name],
            cwd=root, capture_output=True, text=True)
        if cp.returncode != 0:
            raise RuntimeError(f"engine-benchmark failed in {root}:\n{cp.stderr[-2000:]}")
        return json.load(open(out.name))
    finally:
        if os.path.exists(out.name):
            os.remove(out.name)


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--reps", type=int, default=5)
    ap.add_argument("--rounds", type=int, default=3)
    ap.add_argument("--effetune-rev", default="b1709da^")
    ap.add_argument("--out", default=None)
    args = ap.parse_args()

    tmp = tempfile.mkdtemp(prefix="effetune-bench-")
    try:
        subprocess.run(
            f"git archive {args.effetune_rev} | tar -x -C {tmp}",
            shell=True, cwd=ROOT, check=True)
        shutil.copy2(
            os.path.join(ROOT, "tests", "engine-benchmark.py"),
            os.path.join(tmp, "tests", "engine-benchmark.py"))
        rounds = [(run_bench(ROOT, args.reps), run_bench(tmp, args.reps)) for _ in range(args.rounds)]
        briq, effetune = (merge([r[i] for r in rounds]) for i in (0, 1))
        assert briq["peq"] == effetune["peq"], "the engines rendered different presets"
    finally:
        shutil.rmtree(tmp, ignore_errors=True)

    out = {"reps": args.reps, "rounds": args.rounds, "briq": briq, "effetune": effetune,
           "effetuneRev": args.effetune_rev}
    text = json.dumps(out, indent=2)
    print(text)
    if args.out:
        open(args.out, "w").write(text + "\n")


if __name__ == "__main__":
    main()
