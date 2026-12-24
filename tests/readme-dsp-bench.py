#!/usr/bin/env python3
"""README DSP efficiency benchmark: latest briq vs EffenTune reference engine.

Runs tests/engine-benchmark.py (factory preset + reference BRIR, 5 s stereo
noise render, 5 reps) against:
  - the current tree (briq Rust/WASM core, SIMD)
  - the pre-briq reference tree (upstream EffeTune SIMD WASM engine), rebuilt
    from git at --effetune-rev (default b1709da^) in a temp directory

Usage:
  python3 tests/readme-dsp-bench.py --reps 5 \
      --out tests/readme-dsp-bench.json
"""
import argparse, json, os, shutil, subprocess, sys, tempfile

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))


def run_bench(root, reps):
    out = tempfile.NamedTemporaryFile(suffix=".json", delete=False)
    out.close()
    try:
        cp = subprocess.run(
            [sys.executable, os.path.join(root, "tests", "engine-benchmark.py"),
             "--reps", str(reps), "--out", out.name],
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
        briq = run_bench(ROOT, args.reps)
        effetune = run_bench(tmp, args.reps)
    finally:
        shutil.rmtree(tmp, ignore_errors=True)

    out = {"reps": args.reps, "briq": briq, "effetune": effetune,
           "effetuneRev": args.effetune_rev}
    text = json.dumps(out, indent=2)
    print(text)
    if args.out:
        open(args.out, "w").write(text + "\n")


if __name__ == "__main__":
    main()
