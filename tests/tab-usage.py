#!/usr/bin/env python3
"""CPU and memory of the app's tab as Chrome's Task Manager counts them.

Live input (Chromium's fake microphone) through the reference preset and BRIR,
in full Chromium with GPU raster. CPU is the renderer process's own CPU time as
% of one core, split by thread (it varies with the core and clock macOS picks:
compare builds by Minstr/s and Mcycles/s); memory its physical footprint (macOS).

  graph    graph view, playback spectrum on
  nofft    graph view, spectrum curve off
  live     Live tab
  surround graph view, live input through Virtual Surround with a room set
  spatial  Spatial tab playing --track through a room set (no live input)
  spatialhidden  the same with the graph in view
  both     Spatial tab playing --track while live input runs
  hidden   another tab in front. Playwright keeps attached pages "visible", so
           it is detached meanwhile and the page's own record is checked.

Usage: python3 tests/tab-usage.py [--root DIR] [--seconds 20] [--runs 3]
       [--only graph,hidden] [--prefs JSON] [--eval JS] [--profile] [--out FILE]
"""
import argparse, collections, ctypes, json, os, re, shutil, statistics, subprocess, sys, tempfile, time
from playwright.sync_api import sync_playwright

HERE = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))


def secs(t):
    out = 0.0
    for part in t.split(":"):
        out = out * 60 + float(part)
    return out


def cpu_seconds(pid):
    return secs(subprocess.check_output(["ps", "-o", "time=", "-p", str(pid)], text=True).strip())


def counters(pid):
    """Retired instructions, cycles and idle wake-ups (rusage_info_v4). Unlike CPU
    time they do not depend on the core type and clock macOS picked."""
    buf = (ctypes.c_uint64 * 64)()
    if ctypes.CDLL(None).proc_pid_rusage(pid, 4, ctypes.byref(buf)):
        raise OSError("proc_pid_rusage")
    f = buf[2:]  # after the 16-byte uuid
    return f[29], f[30], f[2] + f[3]


def thread_seconds(pid):
    """CPU seconds (user + system) of each thread, in thread order."""
    rows = subprocess.check_output(["ps", "-M", "-p", str(pid)], text=True).splitlines()[1:]
    return [sum(secs(t) for t in re.findall(r"\d+:\d\d\.\d\d", r)[:2]) for r in rows]


def sample(pid, path=None, seconds=1):
    path = path or os.path.join(tempfile.gettempdir(), f"tab-usage-{pid}.txt")
    subprocess.run(["sample", str(pid), str(seconds), "-file", path], capture_output=True)
    return re.findall(r"^    \d+ Thread_\d+(?::)?\s*(.*)$", open(path).read(), re.M)


def footprint_mb(pid):
    text = subprocess.run(["footprint", "-p", str(pid)], capture_output=True, text=True).stdout
    m = re.search(r"Footprint:\s+([\d.]+)\s*(KB|MB|GB)", text)
    return float(m[1]) * {"KB": 1 / 1024, "MB": 1, "GB": 1024}[m[2]] if m else 0


def measure(pid, gpu, seconds, runs):
    cpu, gcpu, threads, counted = [], [], collections.Counter(), 0
    names = sample(pid)
    c0, t0 = counters(pid), time.time()
    for _ in range(runs):
        th0, a, g, t = thread_seconds(pid), cpu_seconds(pid), cpu_seconds(gpu), time.time()
        time.sleep(seconds)
        w, th1 = time.time() - t, thread_seconds(pid)
        cpu.append(100 * (cpu_seconds(pid) - a) / w)
        gcpu.append(100 * (cpu_seconds(gpu) - g) / w)
        if len(th0) != len(names):  # a pool thread came or went
            names = sample(pid)
        if len(th0) == len(th1) == len(names):
            counted += 1
            for n, x, y in zip(names, th0, th1):
                n = re.sub(r"DispatchQueue_\d+: ", "", n).strip()
                threads[re.sub(r"\s+\(serial\)", "", n) or "?"] += 100 * (y - x) / w
    c1, w = counters(pid), time.time() - t0
    return {"Minstr/s": round((c1[0] - c0[0]) / w / 1e6, 1), "Mcycles/s": round((c1[1] - c0[1]) / w / 1e6, 1),
            "wakeups/s": round((c1[2] - c0[2]) / w),
            "cpu": round(statistics.median(cpu), 1), "cpuRuns": [round(c, 1) for c in cpu],
            "gpuProcessCpu": round(statistics.median(gcpu), 1), "footprintMB": round(footprint_mb(pid), 1),
            "threads": {k: round(v / counted, 2) for k, v in threads.most_common(8) if v >= 0.1 * counted}}


SETUP = """async (brir) => {
  document.querySelector('.intro-x')?.click();
  loadFactoryPreset();
  await new Promise((r) => setTimeout(r, 800));
  const b = await (await fetch(encodeURI('test_suite/' + brir))).arrayBuffer();
  await handleBrirFiles([new File([b], brir, { type: 'audio/wav' })]);
  await new Promise((r) => setTimeout(r, 1200));
  window.__hiddenLog = [];
  document.addEventListener('visibilitychange', () => __hiddenLog.push(document.hidden));
  startLiveInput();
}"""


# Synthetic room sets, as long as the reference BRIR.
SURROUND = """async () => {
  const taps = 26424, f = new Float32Array(16 * taps);
  for (let p = 0; p < 16; p++) for (let i = 0; i < taps; i++) f[p * taps + i] = 0.3 * (Math.random() - 0.5) * Math.exp(-i / 5000);
  setUpmix71BrirSetData(f, audioEngine.ctx.sampleRate);
  state.upmix71.brirSetMeta = { key: 'test', fs: audioEngine.ctx.sampleRate, taps };
  state.upmix71.source = 'brir';
  state.upmix71.live = true;
  if (!await setUpmix71Enabled(true)) throw new Error('surround did not start');
  await rebuildAudioDspChain();
}"""
SPATIAL = """async () => {
  stopLiveInput();
  if (state.upmix71.enabled) await setUpmix71Enabled(false);
  const taps = 26424, f = new Float32Array(24 * taps);
  for (let p = 0; p < 24; p++) for (let i = 0; i < taps; i++) f[p * taps + i] = (Math.random() - 0.5) * Math.exp(-i / 5000);
  await persistIdbPut('kv', 'spatialBrirV2', { key: 'test', fs: 48000, taps, data: f.buffer });
  state.spatial = { brirSetMeta: { key: 'test', fs: 48000, taps, spaceId: ashSpaceSelect.value, listenerName: 'test', layout: '7.1.4' }, repeat: 'one' };
  syncSpatialPanel();
}"""


def pick_file(page, selector, path):
    """As the file dialog does it. Playwright's own way sends the file through the
    page as text on this kind of connection, which leaves hundreds of MB behind."""
    cdp = page.context.new_cdp_session(page)
    root = cdp.send("DOM.getDocument")["root"]["nodeId"]
    node = cdp.send("DOM.querySelector", {"nodeId": root, "selector": selector})["nodeId"]
    cdp.send("DOM.setFileInputFiles", {"files": [os.path.abspath(path)], "nodeId": node})
    cdp.detach()


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--root", default=HERE)
    ap.add_argument("--seconds", type=float, default=20)
    ap.add_argument("--runs", type=int, default=3)
    ap.add_argument("--port", type=int, default=8171)
    ap.add_argument("--track", help="E-AC-3 JOC file for spatial")
    ap.add_argument("--only", default="graph,nofft,live,hidden")
    ap.add_argument("--prefs", default="", help='live prefs, e.g. {"meterFps":10}')
    ap.add_argument("--controls", default="", help='saved controls, e.g. {"liveLatencyHintSelect":"playback"}')
    ap.add_argument("--eval", default="", help="JS run before measuring")
    ap.add_argument("--warm", type=float, default=0, help="seconds to run first: V8 still compiles for a while after a start")
    ap.add_argument("--js-flags", default="", help="V8 flags, e.g. --trace-deopt (printed to --out + .v8)")
    ap.add_argument("--profile", action="store_true", help="save sample(1) and footprint output next to --out")
    ap.add_argument("--out")
    args = ap.parse_args()
    server = subprocess.Popen([sys.executable, "-m", "http.server", str(args.port), "--bind", "127.0.0.1"],
                              cwd=args.root, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    profile = tempfile.mkdtemp(prefix="tab-usage-")
    result, errors, chrome = {"root": args.root, "seconds": args.seconds, "runs": args.runs}, [], None
    try:
        with sync_playwright() as p:
            chrome = subprocess.Popen([
                p.chromium.executable_path, "--headless=new", f"--remote-debugging-port={args.port + 1}",
                f"--user-data-dir={profile}", "--no-first-run", "--use-mock-keychain", "--window-size=1440,860",
                "--force-device-scale-factor=2", "--autoplay-policy=no-user-gesture-required",
                "--use-fake-device-for-media-stream", "--use-fake-ui-for-media-stream",
                "--enable-gpu-rasterization", "--use-angle=metal", "--mute-audio",
                *([f"--js-flags={args.js_flags}", "--no-sandbox"] if args.js_flags else []), "about:blank"],
                stdout=open(f"{args.out}.v8", "w") if args.js_flags else subprocess.DEVNULL, stderr=subprocess.DEVNULL)
            time.sleep(2)
            url = f"http://127.0.0.1:{args.port}/index.html"

            def attach():
                b = p.chromium.connect_over_cdp(f"http://127.0.0.1:{args.port + 1}")
                c = b.contexts[0]
                pg = next((x for x in c.pages if x.url.startswith(url)), None) or c.pages[0]
                return b, c, pg

            browser, ctx, page = attach()
            page.on("pageerror", lambda e: errors.append(str(e)))
            page.on("crash", lambda *_: errors.append("tab crashed"))
            page.goto(url, wait_until="commit"); page.wait_for_timeout(2500)
            if args.prefs:
                page.evaluate("(v) => saveLivePrefs(v)", json.loads(args.prefs))
            if args.controls:
                page.evaluate("""(c) => { const s = JSON.parse(localStorage.getItem('pubic.settings.v1') || '{}');
                    s.controls = s.controls || {}; for (const k in c) s.controls[k] = { v: c[k] };
                    addEventListener('pagehide', () => localStorage.setItem('pubic.settings.v1', JSON.stringify(s))); }""",
                              json.loads(args.controls))
            page.reload(wait_until="commit"); page.wait_for_timeout(2500)  # now under the service worker: isolated
            brir = next(f for f in os.listdir(f"{HERE}/test_suite") if f.startswith("BRIR"))
            page.evaluate(SETUP, brir)
            page.wait_for_function("liveRoutingState.active && audioEngine.ctx.state === 'running'")
            if args.eval:
                page.evaluate(args.eval)
            info = browser.new_browser_cdp_session().send("SystemInfo.getProcessInfo")["processInfo"]
            pids = [x["id"] for x in info if x["type"] == "renderer"]
            before = {x: counters(x)[0] for x in pids}
            # Other renderers exist (the page before the reload, browser UI), so
            # let the page's own process stand out.
            page.evaluate("() => { const t = performance.now(); while (performance.now() - t < 600); }")
            pid = max(pids, key=lambda x: counters(x)[0] - before[x])
            gpu = next(x["id"] for x in info if x["type"] == "GPU")
            result["page"] = page.evaluate("""() => ({ engine: audioEngine.engineInfo, isolated: crossOriginIsolated,
                baseLatencyMs: audioEngine.ctx.baseLatency * 1000, rate: audioEngine.ctx.sampleRate,
                view: [innerWidth, innerHeight, devicePixelRatio] })""")
            print(json.dumps(result["page"]), flush=True)
            time.sleep(args.warm)
            for name in args.only.split(","):
                page.bring_to_front()
                if name == "surround":
                    page.evaluate(SURROUND)
                    page.wait_for_function("upmix71StageBackend() === 'WASM'", timeout=20000)
                if name in ("spatial", "both"):
                    page.evaluate(SPATIAL if name == "spatial" else SPATIAL.replace("stopLiveInput();", ""))
                    page.evaluate("document.getElementById('uiTabBtn-spatial').click()")
                    pick_file(page, "#spatialFileInput", args.track)
                    page.wait_for_function("spatialNowChips.children.length > 2")
                    page.evaluate("spatialPlayPauseBtn.click()")
                    page.wait_for_function("window.__spatialPlaying && /·/.test(spatialObjectsBtn.textContent)", timeout=20000)
                page.evaluate("(t) => document.getElementById('uiTabBtn-' + t)?.click()",
                              "spatial" if name == "both" else name if name in ("live", "spatial") else "analyze")
                page.evaluate("(on) => { state.visibleCurves.liveFft = on; renderCanvas(); }", name != "nofft")
                other = None
                if name == "hidden":
                    other = ctx.new_page(); other.bring_to_front()
                    browser.close()  # detaches only; the browser keeps running
                time.sleep(6 if name == "hidden" else 4)
                result[name] = measure(pid, gpu, args.seconds, args.runs)
                if args.profile and args.out:
                    sample(pid, f"{args.out}.{name}.sample.txt", 8)
                    with open(f"{args.out}.{name}.footprint.txt", "w") as f:
                        f.write(subprocess.run(["footprint", "-p", str(pid)], capture_output=True, text=True).stdout)
                if name == "hidden":
                    browser, ctx, page = attach()
                    result[name]["wasHidden"] = page.evaluate("__hiddenLog.includes(true)")
                print(name, json.dumps(result[name]), flush=True)
            result["pageEnd"] = page.evaluate("""() => ({ jsHeapMB: performance.memory.usedJSHeapSize / 1048576,
                live: liveRoutingState.active, ctx: audioEngine.ctx.state })""")
            print(json.dumps(result["pageEnd"]))
            browser.close()
    finally:
        server.terminate()
        if chrome:
            chrome.terminate(); chrome.wait()
        shutil.rmtree(profile, ignore_errors=True)
    result["pageerrors"] = errors
    if errors:
        print("pageerrors", errors)
    if args.out:
        with open(args.out, "w") as f:
            json.dump(result, f, indent=1)
    return 1 if errors else 0


if __name__ == "__main__":
    sys.exit(main())
