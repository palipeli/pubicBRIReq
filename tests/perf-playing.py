#!/usr/bin/env python3
"""Playing-on-Analyze performance probe (file playback, graph visible).

Measures main-thread cost per 10 s window in three states on the same page:
  fftOn  - template track playing, live-FFT curve visible (20 fps graph redraw)
  fftOff - playing, live-FFT curve hidden (meter loop only)
  paused - paused, live-FFT curve visible (meter loop asleep)

ScriptDuration is the deterministic A/B signal; TaskDuration includes
headless software-rendering noise. Run 3x per tree and take medians.

Usage: python3 tests/perf-playing.py [--root DIR] [--seconds 10] [--port 8161]
--root selects the tree under test (default: this repo), so a baseline
snapshot and a candidate tree can be compared with one harness.
"""
import argparse, json, os, subprocess, sys, time
from playwright.sync_api import sync_playwright


def metrics(cdp):
    return {x["name"]: x["value"] for x in cdp.send("Performance.getMetrics")["metrics"]}


def window(page, cdp, label, seconds):
    a = metrics(cdp)
    t0 = time.time()
    page.wait_for_timeout(int(seconds * 1000))
    wall = time.time() - t0
    b = metrics(cdp)
    return {
        "label": label, "wallS": round(wall, 2),
        "taskPct": round(100 * (b["TaskDuration"] - a["TaskDuration"]) / wall, 3),
        "scriptPct": round(100 * (b["ScriptDuration"] - a["ScriptDuration"]) / wall, 3),
        "layoutPct": round(100 * (b["LayoutDuration"] - a["LayoutDuration"]) / wall, 3),
        "stylePct": round(100 * (b["RecalcStyleDuration"] - a["RecalcStyleDuration"]) / wall, 3),
        "heapMB": round(b.get("JSHeapUsedSize", 0) / 1048576, 1),
    }


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--root", default=os.path.dirname(os.path.dirname(os.path.abspath(__file__))))
    ap.add_argument("--seconds", type=float, default=10.0)
    ap.add_argument("--port", type=int, default=8161)
    ap.add_argument("--out", default=None)
    args = ap.parse_args()
    url = f"http://127.0.0.1:{args.port}/index.html"
    server = subprocess.Popen(
        [sys.executable, "-m", "http.server", str(args.port), "--bind", "127.0.0.1"],
        cwd=args.root, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    errors = []
    try:
        time.sleep(1.0)
        with sync_playwright() as p:
            browser = p.chromium.launch(headless=True, args=["--autoplay-policy=no-user-gesture-required"])
            page = browser.new_page(viewport={"width": 1400, "height": 1100})
            page.on("pageerror", lambda e: errors.append(str(e)))
            page.goto(url, wait_until="domcontentloaded")
            page.wait_for_timeout(4000)
            page.evaluate("document.querySelector('.intro-x')?.click()")
            page.wait_for_timeout(2000)
            page.evaluate("toggleAudioPlayPause()")
            page.wait_for_timeout(1500)
            if not page.evaluate("!audioEl.paused"):
                print(json.dumps({"error": "template track did not start"}))
                return 1
            cdp = page.context.new_cdp_session(page)
            cdp.send("Performance.enable")
            out = {"root": args.root, "seconds": args.seconds}
            out["fftOn"] = window(page, cdp, "analyze-playing-fftOn", args.seconds)
            page.evaluate("state.visibleCurves.liveFft = false; renderCanvas();")
            page.wait_for_timeout(800)
            out["fftOff"] = window(page, cdp, "analyze-playing-fftOff", args.seconds)
            page.evaluate("state.visibleCurves.liveFft = true; if (!audioEl.paused) toggleAudioPlayPause();")
            page.wait_for_timeout(1200)
            out["paused"] = window(page, cdp, "analyze-paused", args.seconds)
            browser.close()
    finally:
        server.terminate()
    out["pageerrors"] = errors
    text = json.dumps(out, indent=2)
    print(text)
    if args.out:
        with open(args.out, "w") as f:
            f.write(text + "\n")
    return 1 if errors else 0


if __name__ == "__main__":
    sys.exit(main())
