#!/usr/bin/env python3
"""Idle / live-silence performance harness (Phase 0 of RUST-PORT-PLAN round 2).

Measures, per scenario window: main-thread task time (CDP Performance),
JS heap, rAF/interval/timeout firings (init-script counters), Worker and
WebAssembly.instantiate constructions since page load. Headless numbers are
relative A/B only (software rendering); real-device CPU authority remains
the browser Task Manager per AGENTS.md conditions card.

Usage: python3 tests/perf-idle.py [--seconds 10] [--out results.json]
       [--skip-live] [--only idle-visible,idle-hidden,live-silent,load]
"""
import argparse, json, os, subprocess, sys, time
from playwright.sync_api import sync_playwright

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
PORT = 8141
URL = f"http://127.0.0.1:{PORT}/index.html"

INIT_SCRIPT = r"""
window.__perf = { raf: 0, intervals: 0, timeouts: 0, workers: 0, wasmInst: 0,
                  intervalByPeriod: {} };
const _raf = window.requestAnimationFrame.bind(window);
window.requestAnimationFrame = (cb) => _raf((ts) => { window.__perf.raf++; cb(ts); });
const _si = window.setInterval.bind(window);
window.setInterval = (cb, ms, ...a) => {
  const key = String(ms || 0);
  return _si(() => {
    window.__perf.intervals++;
    window.__perf.intervalByPeriod[key] = (window.__perf.intervalByPeriod[key] || 0) + 1;
    cb(...a);
  }, ms);
};
const _st = window.setTimeout.bind(window);
window.setTimeout = (cb, ms, ...a) => _st(() => { window.__perf.timeouts++; cb(...a); }, ms);
const _Worker = window.Worker;
window.Worker = function (...a) { window.__perf.workers++; return new _Worker(...a); };
window.Worker.prototype = _Worker.prototype;
const _inst = WebAssembly.instantiate.bind(WebAssembly);
WebAssembly.instantiate = (...a) => { window.__perf.wasmInst++; return _inst(...a); };
window.__perfReset = () => {
  window.__perf.raf = 0; window.__perf.intervals = 0; window.__perf.timeouts = 0;
  window.__perf.intervalByPeriod = {};
};
"""


def cdp_metrics(cdp):
    m = cdp.send("Performance.getMetrics")["metrics"]
    d = {x["name"]: x["value"] for x in m}
    return {
        "taskDurationS": d.get("TaskDuration", 0),
        "scriptDurationS": d.get("ScriptDuration", 0),
        "jsHeapUsedBytes": d.get("JSHeapUsedSize", 0),
        "jsHeapTotalBytes": d.get("JSHeapTotalSize", 0),
        "layoutDurationS": d.get("LayoutDuration", 0),
        "recalcStyleDurationS": d.get("RecalcStyleDuration", 0),
    }


def window_measure(page, cdp, seconds):
    page.evaluate("window.__perfReset && window.__perfReset()")
    a = cdp_metrics(cdp)
    t0 = time.time()
    page.wait_for_timeout(int(seconds * 1000))
    wall = time.time() - t0
    b = cdp_metrics(cdp)
    counters = page.evaluate("window.__perf")
    return {
        "wallS": round(wall, 2),
        "mainThreadCpuPctOfOneCore": round(100.0 * (b["taskDurationS"] - a["taskDurationS"]) / wall, 3),
        "scriptCpuPct": round(100.0 * (b["scriptDurationS"] - a["scriptDurationS"]) / wall, 3),
        "layoutPct": round(100.0 * (b["layoutDurationS"] - a["layoutDurationS"]) / wall, 3),
        "stylePct": round(100.0 * (b["recalcStyleDurationS"] - a["recalcStyleDurationS"]) / wall, 3),
        "jsHeapUsedMB": round(b["jsHeapUsedBytes"] / 1048576, 1),
        "rafTicks": counters["raf"], "intervalTicks": counters["intervals"],
        "timeoutTicks": counters["timeouts"],
        "intervalByPeriod": counters["intervalByPeriod"],
    }


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--seconds", type=float, default=10.0)
    ap.add_argument("--out", default=None)
    ap.add_argument("--skip-live", action="store_true")
    ap.add_argument("--only", default="")
    args = ap.parse_args()
    only = {s for s in args.only.split(",") if s}

    server = subprocess.Popen(
        [sys.executable, "-m", "http.server", str(PORT), "--bind", "127.0.0.1"],
        cwd=ROOT, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    results = {"secondsPerWindow": args.seconds, "scenarios": {}}
    errors = []
    try:
        time.sleep(1.0)
        with sync_playwright() as p:
            browser = p.chromium.launch(headless=True, args=[
                "--autoplay-policy=no-user-gesture-required",
                "--use-fake-device-for-media-stream",
                "--use-fake-ui-for-media-stream",
            ])
            page = browser.new_page(viewport={"width": 1400, "height": 1100})
            page.on("pageerror", lambda e: errors.append(str(e)))
            page.add_init_script(INIT_SCRIPT)
            cdp = page.context.new_cdp_session(page)
            cdp.send("Performance.enable")
            page.goto(URL, wait_until="domcontentloaded")
            page.wait_for_timeout(4000)
            page.evaluate("document.querySelector('.intro-x')?.click()")
            page.wait_for_timeout(3000)  # settle: restore, prewarm linger etc.

            if not only or "load" in only:
                res = page.evaluate("""() => {
                  const entries = performance.getEntriesByType('resource');
                  let decoded = 0; for (const e of entries) decoded += (e.decodedBodySize || 0);
                  return { resources: entries.length, decodedMB: +(decoded/1048576).toFixed(2),
                           navigation: performance.getEntriesByType('navigation')[0]?.duration };
                }""")
                counters = page.evaluate("window.__perf")
                results["scenarios"]["load"] = {
                    **res, "workersConstructed": counters["workers"],
                    "wasmInstantiates": counters["wasmInst"],
                    "jsHeapUsedMB": round(cdp_metrics(cdp)["jsHeapUsedBytes"] / 1048576, 1),
                }

            if not only or "idle-visible" in only:
                results["scenarios"]["idle-visible"] = window_measure(page, cdp, args.seconds)

            if not only or "idle-hidden" in only:
                page.evaluate("""() => {
                  Object.defineProperty(document, 'visibilityState', { configurable: true, get: () => 'hidden' });
                  Object.defineProperty(document, 'hidden', { configurable: true, get: () => true });
                  document.dispatchEvent(new Event('visibilitychange'));
                }""")
                results["scenarios"]["idle-hidden-simulated"] = window_measure(page, cdp, args.seconds)
                page.evaluate("""() => {
                  delete document.visibilityState; delete document.hidden;
                  document.dispatchEvent(new Event('visibilitychange'));
                }""")

            if not args.skip_live and (not only or "live-silent" in only):
                page.evaluate("document.getElementById('uiTabBtn-live').click()")
                page.wait_for_timeout(800)
                page.evaluate("document.getElementById('liveInputToggleBtn')?.click()")
                deadline = time.time() + 10
                while time.time() < deadline and not page.evaluate("liveRoutingState.active"):
                    page.wait_for_timeout(350)
                if page.evaluate("liveRoutingState.active"):
                    page.wait_for_timeout(1500)
                    results["scenarios"]["live-silent"] = window_measure(page, cdp, args.seconds)
                    page.evaluate("document.getElementById('liveInputToggleBtn')?.click()")
                else:
                    results["scenarios"]["live-silent"] = {"error": "live input did not start"}
    finally:
        server.terminate()
    results["pageerrors"] = errors
    out = json.dumps(results, indent=2)
    print(out)
    if args.out:
        with open(args.out, "w") as f:
            f.write(out + "\n")
    return 1 if errors else 0


if __name__ == "__main__":
    sys.exit(main())
