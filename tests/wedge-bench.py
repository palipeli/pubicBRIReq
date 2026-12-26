#!/usr/bin/env python3
"""Wedge detection and recovery: injected faults, headless Chromium.

Each case runs live input in its own page and replaces the context's clocks
with a faulty one, then reads the wedge log: time to detection, time to
verified recovery, or (healthy cases) that nothing triggered. Faults end when
the output stream is restarted (suspend) or the context is replaced.
--root measures another checkout (A/B). Exit 1 if a limit is missed.
"""
import argparse, json, os, statistics, subprocess, sys, time
from playwright.sync_api import sync_playwright

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
PORT = 8152

# name: (limit in ms to detect, limit in ms to recover), None = must not trigger
CASES = {
    "frozen": (1000, 2000),
    "frozen, restart does not help": (1000, 4000),
    "output clock frozen": (1000, 2000),
    "20% speed": (3500, 4500),
    "second wedge 3 s later": (1000, 2000),
    "output device lost": (200, 1000),
    "healthy: 100 ms device buffer": None,
    "healthy: 500 ms device buffer": None,
    "healthy: 300 ms dropout": None,
    "healthy: page blocked 1.5 s": None,
}

RUN = r"""async (name) => {
  const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
  const proto = AudioContext.prototype;
  const clock = Object.getOwnPropertyDescriptor(BaseAudioContext.prototype, 'currentTime').get;
  // map: seconds since the fault -> seconds the context reports.
  const fault = (ctx, map, { outputOnly = false, restartHeals = true, buffer = 0 } = {}) => {
    const t0 = clock.call(ctx);
    const now = () => t0 + map(clock.call(ctx) - t0);
    const heal = () => { for (const k of ['currentTime', 'getOutputTimestamp', 'baseLatency', 'suspend']) delete ctx[k]; };
    const set = (k, d) => Object.defineProperty(ctx, k, { configurable: true, ...d });
    if (!outputOnly) set('currentTime', { get: now });
    set('getOutputTimestamp', { value: () => ({ contextTime: now(), performanceTime: performance.now() }) });
    if (buffer) set('baseLatency', { get: () => buffer });
    if (restartHeals) set('suspend', { value: () => { heal(); return proto.suspend.call(ctx); } });
  };
  const since = (t) => dumpWedgeLog().filter((e) => Date.parse(e.t) >= t);
  const measure = async (apply) => {
    const t = Date.now();
    apply();
    for (;;) {
      await sleep(25);
      const log = since(t);
      const hit = log.find((e) => e.kind === 'detector-trigger' || e.kind === 'ctx-error');
      const end = hit && log.find((e) => e.kind === 'recovery-end' && e.verified && e.t >= hit.t);
      if (end || Date.now() - t > 14000) {
        return { detect: hit ? Date.parse(hit.t) - t : null, recover: end ? Date.parse(end.t) - t : null };
      }
    }
  };
  // Settle; vary the phase against the detector's sampling.
  await sleep(2500 + Math.random() * 1000);
  const ctx = audioEngine.ctx;
  const frozen = () => 0;
  if (name === 'frozen') return measure(() => fault(ctx, frozen));
  if (name === 'frozen, restart does not help') return measure(() => fault(ctx, frozen, { restartHeals: false }));
  if (name === 'output clock frozen') return measure(() => fault(ctx, frozen, { outputOnly: true }));
  if (name === '20% speed') return measure(() => fault(ctx, (t) => t * 0.2));
  if (name === 'second wedge 3 s later') {
    await measure(() => fault(ctx, frozen));
    await sleep(3000);
    return measure(() => fault(audioEngine.ctx, frozen));
  }
  if (name === 'output device lost') {
    // As logged with a real device: render error, and no resume until the
    // context has left that output.
    saveLivePrefs({ outputDevice: { deviceId: 'gone', label: 'Gone', groupId: '' } });
    let sink = 'gone';
    const set = (k, d) => Object.defineProperty(ctx, k, { configurable: true, ...d });
    set('sinkId', { get: () => sink });
    set('setSinkId', { value: async (id) => { sink = id; } });
    set('resume', { value: () => (sink === 'gone' ? new Promise(() => {}) : proto.resume.call(ctx)) });
    liveRoutingState.sinkTransitionInFlight = true;
    await ctx.suspend();
    liveRoutingState.sinkTransitionInFlight = false;
    const result = await measure(() => ctx.dispatchEvent(new Event('error')));
    return { ...result, rebuilt: audioEngine.ctx !== ctx };
  }
  const t = Date.now();
  const steps = (b) => (x) => Math.floor(x / b) * b;
  if (name.includes('100 ms')) fault(ctx, steps(0.1), { buffer: 0.1 });
  if (name.includes('500 ms')) fault(ctx, steps(0.5), { buffer: 0.5 });
  if (name.includes('dropout')) fault(ctx, (x) => (x < 2 ? x : Math.max(2, x - 0.3)));
  if (name.includes('blocked')) for (let i = 0; i < 3; i++) {
    const end = performance.now() + 1500;
    while (performance.now() < end);
    await sleep(700);
  }
  await sleep(6000);
  return { triggers: since(t).filter((e) => e.kind === 'detector-trigger').length };
}"""

# Healthy path: the real clocks are read, plus an offset that keeps them advancing.
COST = r"""() => {
  const n = 20000, ctx = audioEngine.ctx, recover = requestAudioRecovery;
  const clock = Object.getOwnPropertyDescriptor(BaseAudioContext.prototype, 'currentTime').get;
  let ts = performance.now(), offset = 0, triggers = 0;
  Object.defineProperty(ctx, 'currentTime', { configurable: true, get: () => clock.call(ctx) + offset });
  Object.defineProperty(ctx, 'getOutputTimestamp', { configurable: true, value: () => {
    const stamp = AudioContext.prototype.getOutputTimestamp.call(ctx);
    return { contextTime: stamp.contextTime + offset };
  } });
  requestAudioRecovery = () => { triggers++; return Promise.resolve(true); };
  const t = performance.now();
  for (let i = 0; i < n; i++) { offset += 0.25; detectAndRecoverWedge(ts += 250); }
  const cost = (performance.now() - t) * 1000 / n;
  delete ctx.currentTime; delete ctx.getOutputTimestamp;
  requestAudioRecovery = recover;
  return triggers ? NaN : cost;
}"""


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--root", default=ROOT)
    ap.add_argument("--trials", type=int, default=2, help="0: only the cost of a detector call")
    ap.add_argument("--only", choices=CASES, help="run one case")
    args = ap.parse_args()
    server = subprocess.Popen([sys.executable, "-m", "http.server", str(PORT), "--bind", "127.0.0.1"],
                              cwd=args.root, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    failed, errors = False, []
    try:
        time.sleep(1)
        with sync_playwright() as p:
            browser = p.chromium.launch(args=["--use-fake-device-for-media-stream", "--use-fake-ui-for-media-stream",
                                              "--autoplay-policy=no-user-gesture-required"])

            def live_page():
                page = browser.new_context().new_page()
                page.on("pageerror", lambda e: errors.append(str(e)))
                page.goto(f"http://127.0.0.1:{PORT}/index.html")
                page.wait_for_function("typeof refreshLiveDetails === 'function'")
                page.evaluate("document.querySelector('.intro-x')?.click()")
                page.evaluate("startLiveInput()")
                page.wait_for_function("liveRoutingState.active && !liveRoutingState.recoveryPromise && !liveRoutingState.busy")
                return page

            results = {name: [] for name in CASES}
            jobs = [name for _ in range(args.trials) for name in CASES if args.only in (None, name)]
            while jobs:  # a few pages at a time, so they do not starve each other
                batch, jobs = jobs[:5], jobs[5:]
                pages = [(name, live_page()) for name in batch]
                for name, page in pages:
                    page.evaluate(f"(name) => {{ window.__run = ({RUN})(name); }}", name)
                for name, page in pages:
                    results[name].append(page.evaluate("window.__run"))
                    page.context.close()
            page = live_page()
            page.wait_for_timeout(2500)
            print(f"detector call: {statistics.median(page.evaluate(COST) for _ in range(5)):.2f} us")
            browser.close()
    finally:
        server.terminate()
    for name, limits in CASES.items() if args.trials else ():
        runs = results[name]
        if not runs:
            continue
        if limits is None:
            ok = all(r["triggers"] == 0 for r in runs)
            text = f"false triggers {[r['triggers'] for r in runs]}"
        else:
            ok = all(r[k] is not None and r[k] <= limit for r in runs for k, limit in zip(("detect", "recover"), limits))
            text = f"detected {[r['detect'] for r in runs]} ms, recovered {[r['recover'] for r in runs]} ms"
            if any(r.get("rebuilt") for r in runs):
                ok, text = False, text + ", engine rebuilt"
        failed |= not ok
        print(("PASS " if ok else "FAIL ") + f"{name}: {text}")
    if errors:
        print("page errors:", errors)
    sys.exit(1 if failed or errors else 0)


if __name__ == "__main__":
    main()
