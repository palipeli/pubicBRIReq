#!/usr/bin/env python3
"""Memory of the app's tab by stage (Chrome's Task Manager value on macOS), as it
is and after a garbage collection, with Chrome's own account of who holds it.

Usage: python3 tests/tab-memory.py [--track FILE.m4a] [--root DIR] [--wait SECONDS]
Stages: app loaded; live input with the reference preset and BRIR; the same with the
Spatial player on; after its stop. The last must be back at the second.
"""
import argparse, importlib.util, json, os, re, shutil, subprocess, sys, tempfile, time
from playwright.sync_api import sync_playwright

HERE = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
spec = importlib.util.spec_from_file_location("tab_usage", f"{HERE}/tests/tab-usage.py")
usage = importlib.util.module_from_spec(spec); spec.loader.exec_module(usage)
NAMES = {"app-specific tag 16": "V8+WASM", "app-specific tag 14": "PartitionAlloc", "app-specific tag 13": "BlinkGC",
         "untagged (VM_ALLOCATE)": "untagged"}


CORE = "Math.round((ashMainCoreState.ex?.memory.buffer.byteLength ?? 0) / 104857.6) / 10"


def cdp_engines(cdp):
    """Memories of ash-core instances the page still reaches."""
    proto = cdp.send("Runtime.evaluate", {"expression": "WebAssembly.Memory.prototype"})["result"]["objectId"]
    found = cdp.send("Runtime.queryObjects", {"prototypeObjectId": proto})["objects"]["objectId"]
    sizes = cdp.send("Runtime.callFunctionOn", {"objectId": found, "returnByValue": True,
        "functionDeclaration": "function() { return this.map((m) => Math.round(m.buffer.byteLength / 104857.6) / 10); }"})["result"]["value"]
    print("    WASM memories the page reaches, MB:", sorted(sizes, reverse=True))
    return sizes


def footprint(pid):
    text = subprocess.run(["footprint", "-p", str(pid)], capture_output=True, text=True).stdout
    out = {"total": round(usage.footprint_mb(pid))}
    # Dirty, clean, reclaimable, regions, category
    for size, unit, name in re.findall(r"^\s*(\d+) (KB|MB) +\d+ \w+ +\d+ \w+ +\d+ +(\S.*)$", text, re.M):
        mb = int(size) / (1024 if unit == "KB" else 1)
        if name != "TOTAL" and mb >= 3:
            out[NAMES.get(name, name)] = round(mb)
    return out


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--track")
    ap.add_argument("--root", default=HERE)
    ap.add_argument("--url", help="a deployed build instead of --root")
    ap.add_argument("--port", type=int, default=8181)
    ap.add_argument("--wait", type=float, default=6)
    ap.add_argument("--generate", action="store_true", help="generate BRIRs and a Spatial room set too (network), then wait for the idle releases, sped up")
    ap.add_argument("--no-gc", action="store_true", help="only as it is: forced collections also shrink the later stages")
    args = ap.parse_args()
    server = subprocess.Popen([sys.executable, "-m", "http.server", str(args.port), "--bind", "127.0.0.1"],
                              cwd=args.root, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    profile, errors = tempfile.mkdtemp(prefix="tab-memory-"), []
    try:
        time.sleep(0.5)
        with sync_playwright() as p:
            ctx = p.chromium.launch_persistent_context(profile, headless=True, channel="chromium", viewport={"width": 1440, "height": 800}, device_scale_factor=2, args=[
                "--autoplay-policy=no-user-gesture-required", "--use-fake-device-for-media-stream",
                "--use-fake-ui-for-media-stream", "--enable-gpu-rasterization", "--use-angle=metal", "--mute-audio"])
            page = ctx.pages[0]
            page.on("pageerror", lambda e: errors.append(str(e)))
            if args.generate:  # 20 s (2 min in older builds) and 1 min of idling
                page.add_init_script("""{ const real = window.setTimeout;
                    window.setTimeout = (f, ms, ...a) => real(f, ms === 120000 || ms === 20000 ? 9000 : ms === 60000 ? 6000 : ms, ...a); }""")
            url = args.url or f"http://127.0.0.1:{args.port}/index.html"
            page.goto(url); page.wait_for_timeout(2500)
            page.reload(); page.wait_for_timeout(3000)
            cdp = ctx.new_cdp_session(page)
            pids = [int(x) for x in subprocess.run(["pgrep", "-f", f"type=renderer.*{profile}"], capture_output=True, text=True).stdout.split()]
            pids = pids or [int(x) for x in subprocess.run(["pgrep", "-f", "headless.*type=renderer|type=renderer.*headless"], capture_output=True, text=True).stdout.split()]
            before = {x: usage.counters(x)[0] for x in pids}
            page.evaluate("() => { const t = performance.now(); while (performance.now() - t < 600); }")
            pid = max(pids, key=lambda x: usage.counters(x)[0] - before[x])

            def stage(name):
                page.wait_for_timeout(int(args.wait * 1000))
                raw = footprint(pid)
                if args.no_gc:
                    return print(f"{name}: {json.dumps(raw)}", flush=True)
                cdp.send("HeapProfiler.collectGarbage"); page.wait_for_timeout(400)
                cdp.send("HeapProfiler.collectGarbage"); page.wait_for_timeout(800)
                print(f"\n{name}: {json.dumps(raw)}\n    collected {json.dumps(footprint(pid))}", flush=True)
                parts = page.evaluate("""async () => { if (!performance.measureUserAgentSpecificMemory) return [];
                    const r = await performance.measureUserAgentSpecificMemory();
                    return r.breakdown.filter((b) => b.bytes > 2e5).map((b) => [Math.round(b.bytes / 1e5) / 10, b.types.join(), (b.attribution[0]?.scope || '') + ' ' + (b.attribution[0]?.url || '').split('/').pop().slice(0, 40)]); }""")
                for part in sorted(parts, reverse=True)[:8]:
                    print("       ", *part)

            stage("loaded")
            brir = next(f for f in os.listdir(f"{HERE}/test_suite") if f.startswith("BRIR"))
            page.evaluate(usage.SETUP, brir)
            page.wait_for_function("liveRoutingState.active && audioEngine.ctx.state === 'running'")
            stage("live")
            if args.generate:
                for space in ("AS-043", "AS-003", "AS-015"):
                    page.evaluate("""async (id) => { await wantAshDatasets(); ashSpaceSelect.value = id;
                        ashSpaceSelect.dispatchEvent(new Event('change', { bubbles: true }));
                        await synthesizeAsh4chBrir(); }""", space)
                stage("three BRIRs generated")
                print("    main core MB", page.evaluate(CORE))
            if args.track:
                if not args.generate:
                    page.evaluate(usage.SPATIAL.replace("stopLiveInput();", ""))
                page.evaluate("document.getElementById('uiTabBtn-spatial').click()")
                usage.pick_file(page, "#spatialFileInput", args.track)
                page.wait_for_function("spatialNowChips.children.length > 2")
                stage("live, Spatial tab open, nothing played")
                if args.generate:
                    page.evaluate("spatialGenerateBtn.click()")
                    page.wait_for_function("/taps at/.test(spatialBrirMeta.textContent)", timeout=90000)
                    print("    main core MB", page.evaluate(CORE))
                page.evaluate("spatialPlayPauseBtn.click()")
                page.wait_for_function("window.__spatialPlaying && /·/.test(spatialObjectsBtn.textContent)", timeout=20000)
                stage("live + spatial")
                if args.generate:
                    page.wait_for_timeout(15000)
                    stage("live + spatial, 20 s later")
                page.evaluate("spatialStopBtn.click(); document.getElementById('uiTabBtn-analyze').click()")
                stage("spatial stopped")
            if args.generate:
                page.wait_for_timeout(12000)
                stage("idle, everything released")
                print("    main core MB", page.evaluate(CORE))
                if max(cdp_engines(cdp)) > 12:
                    errors.append("a large WASM memory is still held after the release")
            ctx.close()
    finally:
        server.terminate()
        shutil.rmtree(profile, ignore_errors=True)
    if errors:
        print("errors", errors)
    return 1 if errors else 0


if __name__ == "__main__":
    sys.exit(main())
