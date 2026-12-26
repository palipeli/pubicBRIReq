#!/usr/bin/env python3
"""Offline equivalence harness for the realtime DSP chain (briq worklet).

Renders the RED Olive preset (tests/equivalence-preset.effetune_preset, the
factory preset the baseline was taken with) + reference test_suite BRIR through
the briq offline path (js/briq-worklet.js renderBriqOffline, latency-aligned)
in an OfflineAudioContext and fingerprints the output.
The frozen baseline in tests/equivalence-baseline.json is the former
WebAudio mirror render (captured before the 2026-12-24 briq-mandatory
decision); briq must match it within --max-residual-db-rel (default
-100 dB rel RMS — measured briq-vs-mirror residual is ~-127 dB).
Do NOT --save-baseline: that would refreeze the baseline from briq and
destroy the independent reference. The flag is kept only for the
historical freeze workflow.
  --max-diff X    also fail if max abs sample diff exceeds X (0 = off)
Self-contained: spawns its own static server on 8137.
"""
import argparse, glob, json, os, subprocess, sys, time
from playwright.sync_api import sync_playwright

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
BASE = os.path.join(ROOT, "tests", "equivalence-baseline.json")
PORT = 8137
URL = f"http://127.0.0.1:{PORT}/index.html"

RENDER_JS = r"""
async () => {
  const fs = 48000, len = fs; // 1 s deterministic noise
  const srcBuf = new OfflineAudioContext(2, len, fs).createBuffer(2, len, fs);
  let seed = 1234567;
  const rnd = () => { seed = (seed * 1103515245 + 12345) & 0x7fffffff; return (seed / 0x40000000) - 1; };
  for (let c = 0; c < 2; c++) {
    const d = srcBuf.getChannelData(c);
    for (let i = 0; i < len; i++) d[i] = rnd() * 0.3;
  }
  const rendered = await renderBriqOffline(srcBuf, null, null);
  const L = rendered.getChannelData(0), R = rendered.getChannelData(1);
  const q = new Array(len * 2);
  for (let i = 0; i < len; i++) {
    q[2 * i] = Math.round(Math.max(-1, Math.min(1, L[i])) * 16777216);
    q[2 * i + 1] = Math.round(Math.max(-1, Math.min(1, R[i])) * 16777216);
  }
  // Node inventory from a just-built branch in a throwaway offline ctx.
  const off = new OfflineAudioContext(2, 128, fs);
  const branch = await tryBuildWorkletBranch(off, null);
  const nodeTypes = {};
  for (const n of branch.nodes) {
    const t = n.constructor.name;
    nodeTypes[t] = (nodeTypes[t] || 0) + 1;
  }
  try { branch.workletNode?.close(); } catch (_) {}
  // Prepared-IR tail statistics (post prepareIr, pre-window lengths vary by mode)
  const irParams = getEffeTuneIrStageParams(null);
  const rawChs = state.brirRawChannels;
  const idx = [0, state.channelOrder === "LL_LR_RL_RR" ? 1 : 2, state.channelOrder === "LL_LR_RL_RR" ? 2 : 1, 3];
  const prepared = prepareBrirEffeTune(idx.map((i) => rawChs[i]), state.sampleRate, irParams || {}).channels;
  const TH = Math.pow(2, -20);
  let lastAbove = 0;
  for (const ch of prepared) {
    for (let i = ch.length - 1; i >= 0; i--) {
      if (Math.abs(ch[i]) > TH) { if (i + 1 > lastAbove) lastAbove = i + 1; break; }
    }
  }
  const ir = await buildBriqIr(fs);
  return {
    samplesQ: q,
    nodeCount: branch.nodes.length,
    nodeTypes,
    convLen: ir ? ir.frames : null,
    irLen: prepared[0].length,
    irLastAbove20: lastAbove,
    irTailRatio: lastAbove / prepared[0].length,
    summary: branch.summaryText
  };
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
    ap.add_argument("--save-baseline", action="store_true")
    ap.add_argument("--max-diff", type=float, default=0.0,
                    help="fail if max abs sample diff exceeds this (0 = off; briq vs frozen mirror baseline is not bit-identical)")
    ap.add_argument("--max-residual-db-rel", type=float, default=-100.0,
                    help="fail if RMS residual vs baseline is above this dB rel (default -100)")
    args = ap.parse_args()

    wavs = glob.glob(os.path.join(ROOT, "test_suite", "*.wav"))
    if not wavs:
        print("FAIL: no reference BRIR in test_suite/"); return 1
    brir_name = os.path.basename(wavs[0])
    print(f"reference BRIR: {brir_name}")

    server = subprocess.Popen(
        [sys.executable, "-m", "http.server", str(PORT), "--bind", "127.0.0.1"],
        cwd=ROOT, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    errors = []
    try:
        time.sleep(1.0)
        with sync_playwright() as p:
            browser = p.chromium.launch(headless=True, args=[
                "--use-fake-device-for-media-stream",
                "--use-fake-ui-for-media-stream",
                "--autoplay-policy=no-user-gesture-required",
            ])
            page = browser.new_page()
            page.on("pageerror", lambda e: errors.append(str(e)))
            page.goto(URL, wait_until="domcontentloaded")
            page.wait_for_timeout(4000)
            page.evaluate("document.querySelector('.intro-x')?.click()")
            page.evaluate("""async () => loadEffeTunePresetObject(
                await (await fetch('tests/equivalence-preset.effetune_preset')).json(),
                'RED Olive et al.effetune_preset')""")
            page.wait_for_timeout(1200)
            ok = page.evaluate(LOAD_JS, brir_name)
            page.wait_for_timeout(1500)
            if not ok or not page.evaluate("state.brirLoaded"):
                print("FAIL: BRIR did not load"); return 1
            res = page.evaluate(RENDER_JS)
            browser.close()
    finally:
        server.terminate()

    if errors:
        print("pageerrors:", errors[:3]); return 1

    print(f"nodes: {res['nodeCount']} {json.dumps(res['nodeTypes'], sort_keys=True)}")
    print(f"summary: {res['summary']}")
    print(f"prepared IR len={res['irLen']} lastAbove-120dBFS={res['irLastAbove20']} "
          f"tail-keep-ratio={res['irTailRatio']:.3f} (trim would keep {res['irTailRatio']*100:.1f}%)")
    print(f"convolver IR frames={res.get('convLen')}")

    if args.save_baseline:
        with open(BASE, "w") as f:
            json.dump(res, f)
        print(f"baseline saved -> {BASE}")
        return 0

    if not os.path.exists(BASE):
        print(f"FAIL: no baseline at {BASE}"); return 1
    with open(BASE) as f:
        base = json.load(f)
    a, b = base["samplesQ"], res["samplesQ"]
    if len(a) != len(b):
        print(f"FAIL: length mismatch {len(a)} vs {len(b)}"); return 1
    import math
    maxq = 0
    sumsq = 0.0
    basesq = 0.0
    for x, y in zip(a, b):
        d = abs(x - y)
        if d > maxq: maxq = d
        sumsq += (d / 16777216.0) ** 2
        basesq += (x / 16777216.0) ** 2
    maxdiff = maxq / 16777216.0
    rms = (sumsq / len(a)) ** 0.5
    base_rms = (basesq / len(a)) ** 0.5 if a else 0.0
    resid_db_rel = (20.0 * math.log10(rms / base_rms)) if (rms > 0 and base_rms > 0) else float("-inf")
    print(f"nodes baseline={base['nodeCount']} now={res['nodeCount']}")
    print(f"maxAbsDiff={maxdiff:.3e} rmsDiff={rms:.3e}")
    print(f"residualRelDb={resid_db_rel:.1f} dB (baseRms={base_rms:.4f}) gate={args.max_residual_db_rel} dB rel")
    if args.max_diff > 0 and maxdiff > args.max_diff:
        print("FAIL: exceeds --max-diff"); return 1
    if resid_db_rel > args.max_residual_db_rel:
        print(f"FAIL: residual above {args.max_residual_db_rel} dB rel"); return 1
    print("PASS")
    return 0

if __name__ == "__main__":
    sys.exit(main())
