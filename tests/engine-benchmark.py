#!/usr/bin/env python3
"""Live-engine benchmark: briq WASM core vs the reference vendor engine.

Runs the factory preset + reference BRIR through the active realtime engine
(tryBuildWorkletBranch) in an OfflineAudioContext and reports:
  - wasm binary size and WebAssembly.compile time
  - node creation time (chain compile + wasm instantiate + IR upload)
  - offline render wall time for a fixed workload (5 s stereo noise)
  - engine heap (wasm memory bytes) after creation

Because the engine under test is whatever the served tree wires up, run this
in both trees to compare:
  python3 tests/engine-benchmark.py            # current tree
Self-contained: spawns its own static server on 8149.
"""
import argparse, glob, json, os, subprocess, sys, time
from playwright.sync_api import sync_playwright

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
PORT = 8149
URL = f"http://127.0.0.1:{PORT}/index.html"

BENCH_JS = r"""
async (reps) => {
  const median = (a) => { const s = [...a].sort((x, y) => x - y); return s[Math.floor(s.length / 2)]; };
  const fs = 48000;
  const seconds = 5;
  const len = fs * seconds;
  // Fixed noise source.
  const mkBuf = (ctx) => {
    const b = ctx.createBuffer(2, len, fs);
    let seed = 424242;
    const rnd = () => { seed = (seed * 1103515245 + 12345) & 0x7fffffff; return (seed / 0x40000000) - 1; };
    for (let c = 0; c < 2; c++) { const d = b.getChannelData(c); for (let i = 0; i < len; i++) d[i] = rnd() * 0.3; }
    return b;
  };
  const factory = structuredClone(state.preset);
  const irStage = factory.pipeline.filter((st) => st.name === "IR Reverb");
  const peqStages = factory.pipeline.filter((st) => st.name === "15Band PEQ" || st.name === "PEQ");
  const workloads = {
    full: null,
    ir: { name: "bench-ir", pipeline: irStage },
    ir_l0: { name: "bench-ir0", pipeline: irStage.map((st) => ({ ...st, parameters: { ...st.parameters, lt: 0 } })) },
    peq: { name: "bench-peq", pipeline: peqStages }
  };
  const results = {};
  let engine = null;
  for (const [wid, override] of Object.entries(workloads)) {
    if (override && !override.pipeline.length) continue;
    const times = [];
    const createTimes = [];
    for (let rep = 0; rep < reps; rep++) {
      const ctx = new OfflineAudioContext(2, len, fs);
      const srcBuf = mkBuf(ctx);
      const t0 = performance.now();
      let branch;
      try { branch = await tryBuildWorkletBranch(ctx, override ? structuredClone(override) : null); }
      catch (e) { return { error: String(e.message || e), engine: audioEngine.engineInfo }; }
      const t1 = performance.now();
      if (!branch) return { error: "worklet branch unavailable", engine: audioEngine.engineInfo };
      engine = audioEngine.engineInfo;
      const src = ctx.createBufferSource();
      src.buffer = srcBuf;
      src.connect(branch.input);
      branch.output.gain.value = 1.0;
      branch.output.connect(ctx.destination);
      src.start(0);
      const t2 = performance.now();
      await ctx.startRendering();
      const t3 = performance.now();
      branch.workletNode?.close();
      createTimes.push(t1 - t0);
      times.push(t3 - t2);
    }
    results[wid] = { renderMsMedian: median(times), createMsMedian: median(createTimes), renderMsAll: times };
  }
  // WASM binary size + compile time for every DSP artifact present.
  const artifacts = {};
  for (const url of [
    "vendor/@effetune/dsp/dist/assets/effetune-dsp.simd.wasm",
    "vendor/briq/briq-simd.wasm",
    "vendor/briq/briq.wasm"
  ]) {
    try {
      const resp = await fetch(url);
      if (!resp.ok) continue;
      const buf = await resp.arrayBuffer();
      const c0 = performance.now();
      await WebAssembly.compile(buf);
      artifacts[url] = { bytes: buf.byteLength, compileMs: performance.now() - c0 };
    } catch (_) {}
  }
  return { engine, reps, seconds, workloads: results, artifacts };
}
"""

LOAD_JS = r"""
async (brirName) => {
  const resp = await fetch(encodeURI('test_suite/' + brirName));
  const buf = await resp.arrayBuffer();
  await handleBrirFiles([new File([buf], brirName, { type: 'audio/wav' })]);
  return state.brirLoaded;
}
"""


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--reps", type=int, default=5)
    ap.add_argument("--out", default=None)
    ap.add_argument("--preset", help="serve this file as the factory preset (same preset in both trees)")
    args = ap.parse_args()

    wavs = sorted(f for f in os.listdir(os.path.join(ROOT, "test_suite"))
                  if f.endswith(".wav") and f.startswith("BRIR"))
    brir_name = wavs[0]

    server = subprocess.Popen(
        [sys.executable, "-m", "http.server", str(PORT), "--bind", "127.0.0.1"],
        cwd=ROOT, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    errors = []
    try:
        time.sleep(1.0)
        with sync_playwright() as p:
            browser = p.chromium.launch(headless=True, args=["--autoplay-policy=no-user-gesture-required"])
            page = browser.new_page()
            page.on("pageerror", lambda e: errors.append(str(e)))
            if args.preset:
                page.route("**/*.effetune_preset*", lambda r: r.fulfill(path=args.preset, content_type="application/json"))
            page.goto(URL, wait_until="domcontentloaded")
            page.wait_for_timeout(4000)
            page.evaluate("document.querySelector('.intro-x')?.click()")
            page.evaluate("loadFactoryPreset()")
            page.wait_for_timeout(1200)
            page.evaluate(LOAD_JS, brir_name)
            page.wait_for_timeout(1500)
            res = page.evaluate(BENCH_JS, args.reps)
            # Parameters of the first enabled PEQ, to check what was rendered.
            res["peq"] = page.evaluate("""() => { const s = state.preset.pipeline.find(s => s.name === "15Band PEQ");
                return JSON.stringify(s.parameters).slice(0, 400); }""")
            browser.close()
    finally:
        server.terminate()
    if errors:
        print("pageerrors:", errors[:3])
        return 1
    print(json.dumps(res, indent=2))
    if args.out:
        with open(args.out, "w") as f:
            json.dump(res, f, indent=2)
    return 0


if __name__ == "__main__":
    sys.exit(main())
