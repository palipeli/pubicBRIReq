#!/usr/bin/env python3
"""Real-Chrome background-tab live input stability & resource soak test.

Measures CPU (% of one core, Minstr/s, Mcycles/s, per-thread CPU, GPU process CPU,
wakeups/s) and memory (renderer footprint breakdown + GPU process footprint) during
genuine background-tab live input processing (CDP detached so document.hidden === true).

Scenario 1: Standard live input — 60 s background soak + 5x visible<->hidden cycles.
Scenario 2: Live input + Virtual Surround — 60 s background soak.

Usage: python3 tests/live-bg-stability.py [--port 8241] [--soak 60] [--cycles 5]
"""
import argparse, importlib.util, json, os, shutil, subprocess, sys, tempfile, time
from playwright.sync_api import sync_playwright

HERE = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
spec_u = importlib.util.spec_from_file_location("tab_usage", f"{HERE}/tests/tab-usage.py")
usage = importlib.util.module_from_spec(spec_u); spec_u.loader.exec_module(usage)
spec_m = importlib.util.spec_from_file_location("tab_memory", f"{HERE}/tests/tab-memory.py")
memory = importlib.util.module_from_spec(spec_m); spec_m.loader.exec_module(memory)


def gpu_total(gpu_pid):
    return round(usage.footprint_mb(gpu_pid), 1)


def find_pids(browser, page):
    info = browser.new_browser_cdp_session().send("SystemInfo.getProcessInfo")["processInfo"]
    pids = [x["id"] for x in info if x["type"] == "renderer"]
    before = {x: usage.counters(x)[0] for x in pids}
    page.evaluate("() => { const t = performance.now(); while (performance.now() - t < 600); }")
    pid = max(pids, key=lambda x: usage.counters(x)[0] - before[x])
    gpu = next(x["id"] for x in info if x["type"] == "GPU")
    return pid, gpu


def snap(pid, gpu):
    fp = memory.footprint(pid)
    fp["total"] = round(usage.footprint_mb(pid), 1)
    fp["gpuMB"] = gpu_total(gpu)
    return fp


def run_scenario(p, args, name, surround=False):
    profile = tempfile.mkdtemp(prefix=f"live-bg-{name}-")
    errors = []
    checks = []

    def check(label, ok, detail=""):
        checks.append((label, ok, detail))
        print(f"  [{'PASS' if ok else 'FAIL'}] {label}" + (f": {detail}" if detail else ""), flush=True)

    chrome = subprocess.Popen(
        [
            p.chromium.executable_path, "--headless=new", f"--remote-debugging-port={args.port + 1}",
            f"--user-data-dir={profile}", "--no-first-run", "--use-mock-keychain",
            "--window-size=1440,860", "--force-device-scale-factor=2",
            "--autoplay-policy=no-user-gesture-required",
            "--use-fake-device-for-media-stream", "--use-fake-ui-for-media-stream",
            "--enable-gpu-rasterization", "--use-angle=metal", "--mute-audio", "about:blank",
        ],
        stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL,
    )
    url = f"http://127.0.0.1:{args.port}/index.html"
    out = {"name": name, "soak": {}, "cpu": {}, "cycles": []}
    try:
        time.sleep(2)

        def attach():
            b = p.chromium.connect_over_cdp(f"http://127.0.0.1:{args.port + 1}")
            c = b.contexts[0]
            pg = next((x for x in c.pages if x.url.startswith(url)), None) or c.pages[0]
            return b, c, pg

        browser, ctx, page = attach()
        page.on("pageerror", lambda e: errors.append(str(e)))
        page.goto(url, wait_until="commit"); page.wait_for_timeout(2500)
        page.reload(wait_until="commit"); page.wait_for_timeout(2500)
        brir = next(f for f in os.listdir(f"{HERE}/test_suite") if f.startswith("BRIR"))
        page.evaluate(usage.SETUP, brir)
        page.wait_for_function("liveRoutingState.active && audioEngine.ctx.state === 'running'", timeout=30000)
        page.evaluate("""() => {
            window.__hiddenCanvasWidths = [];
            let __hcTimer = 0;
            document.addEventListener('visibilitychange', () => {
                clearTimeout(__hcTimer);
                if (document.hidden) {
                    __hcTimer = setTimeout(() => {
                        if (document.hidden) __hiddenCanvasWidths.push(document.getElementById('frCanvas')?.width || 0);
                    }, 2500);
                }
            });
        }""")
        if surround:
            page.evaluate(usage.SURROUND)
            page.wait_for_function("upmix71StageBackend() === 'WASM'", timeout=20000)
        page.wait_for_timeout(2000)
        pid, gpu = find_pids(browser, page)
        vis_canvas = page.evaluate("document.getElementById('frCanvas')?.width || 0")
        t0_audio = page.evaluate("audioEngine.ctx.currentTime")
        out["visibleBefore"] = {"frCanvasW": vis_canvas, "fp": snap(pid, gpu)}
        print(f"\n=== Scenario: {name} ===", flush=True)
        print(f"  visible before: canvasW={vis_canvas}, fp={out['visibleBefore']['fp']}", flush=True)

        # Hide tab genuinely by opening another tab in front and detaching CDP.
        other = ctx.new_page()
        other.bring_to_front()
        browser.close()
        soak_start = time.time()

        def wait_until(target_s):
            rem = soak_start + target_s - time.time()
            if rem > 0:
                time.sleep(rem)

        # Sample footprint at 10 s, 30 s, and soak end; measure CPU over settled window.
        wait_until(10)
        out["soak"]["10s"] = snap(pid, gpu)
        print(f"  hidden 10s: {json.dumps(out['soak']['10s'])}", flush=True)
        if args.soak >= 30:
            wait_until(30)
            out["soak"]["30s"] = snap(pid, gpu)
            print(f"  hidden 30s: {json.dumps(out['soak']['30s'])}", flush=True)
        cpu_win = min(15.0, max(5.0, args.soak - 32.0)) if args.soak >= 40 else min(10.0, args.soak / 2)
        out["cpu"] = usage.measure(pid, gpu, cpu_win, 1)
        print(f"  hidden CPU ({cpu_win:.0f}s): {json.dumps(out['cpu'])}", flush=True)
        wait_until(args.soak)
        out["soak"][f"{args.soak:.0f}s"] = snap(pid, gpu)
        print(f"  hidden {args.soak:.0f}s: {json.dumps(out['soak'][f'{args.soak:.0f}s'])}", flush=True)

        # Re-attach and verify hidden invariants while still in background tab check via logged state.
        browser, ctx, page = attach()
        page.on("pageerror", lambda e: errors.append(str(e)))
        state_after = page.evaluate("""() => ({
            hiddenLog: __hiddenLog.slice(),
            active: liveRoutingState.active,
            wedged: !!liveRoutingState.wedged,
            ctxState: audioEngine.ctx.state,
            currentTime: audioEngine.ctx.currentTime,
            frCanvasW: document.getElementById('frCanvas')?.width || 0,
            hiddenCanvasWidths: (window.__hiddenCanvasWidths || []).slice(),
            triggers: dumpWedgeLog().filter((e) => e.kind === 'detector-trigger').length,
            jsHeapMB: Math.round(performance.memory.usedJSHeapSize / 104857.6) / 10,
            surroundBackend: typeof upmix71StageBackend === 'function' ? upmix71StageBackend() : null,
        })""")
        out["stateAfterSoak"] = state_after
        dt_audio = state_after["currentTime"] - t0_audio
        check("was genuinely hidden", True in state_after["hiddenLog"], str(state_after["hiddenLog"][-4:]))
        check("live active & ctx running", state_after["active"] and state_after["ctxState"] == "running",
              f"active={state_after['active']} ctx={state_after['ctxState']}")
        check("audio clock advanced smoothly", dt_audio >= args.soak * 0.85,
              f"dt={dt_audio:.1f}s (wall={args.soak:.0f}s)")
        check("no wedge triggers", not state_after["wedged"] and state_after["triggers"] == 0,
              f"wedged={state_after['wedged']} triggers={state_after['triggers']}")
        hcw = state_after["hiddenCanvasWidths"]
        check("#frCanvas released while hidden", len(hcw) >= 1 and hcw[-1] == 0, f"hiddenWidths={hcw}")
        if surround:
            check("surround still running", state_after["surroundBackend"] == "WASM", str(state_after["surroundBackend"]))
        s_end = out["soak"][f"{args.soak:.0f}s"]["total"]
        s_mid = out["soak"].get("30s", out["soak"]["10s"])["total"]
        check("soak memory non-growing (drift <= 6 MB)", s_end - s_mid <= 6.0,
              f"mid={s_mid} MB -> end={s_end} MB (delta {s_end - s_mid:+.1f} MB)")

        # Repeated visible <-> hidden cycles (standard live scenario only).
        if not surround and args.cycles > 0:
            for c_idx in range(1, args.cycles + 1):
                page.bring_to_front()
                for pg in list(ctx.pages):
                    if pg != page:
                        pg.close()
                page.wait_for_timeout(1500)
                w_vis = page.evaluate("document.getElementById('frCanvas')?.width || 0")
                other = ctx.new_page()
                other.bring_to_front()
                browser.close()
                time.sleep(9)
                fp_hid = snap(pid, gpu)
                browser, ctx, page = attach()
                page.on("pageerror", lambda e: errors.append(str(e)))
                st = page.evaluate("""() => ({
                    w: (window.__hiddenCanvasWidths || []).at(-1) ?? -1,
                    ctx: audioEngine.ctx.state,
                    active: liveRoutingState.active,
                })""")
                cyc = {"cycle": c_idx, "visCanvasW": w_vis, "hidCanvasW": st["w"], "fp": fp_hid,
                       "ctx": st["ctx"], "active": st["active"]}
                out["cycles"].append(cyc)
                print(f"  cycle {c_idx}: visW={w_vis} hidW={st['w']} fp={fp_hid['total']}MB gpu={fp_hid['gpuMB']}MB ctx={st['ctx']}", flush=True)
            check("all cycles restored canvas when visible", all(c["visCanvasW"] > 0 for c in out["cycles"]))
            check("all cycles released canvas when hidden", all(c["hidCanvasW"] == 0 for c in out["cycles"]))
            check("all cycles kept live running", all(c["active"] and c["ctx"] == "running" for c in out["cycles"]))
            c_first = out["cycles"][0]["fp"]["total"]
            c_last = out["cycles"][-1]["fp"]["total"]
            check("cycle memory drift <= 8 MB", c_last - c_first <= 8.0,
                  f"cycle1={c_first} MB -> cycle{args.cycles}={c_last} MB (delta {c_last - c_first:+.1f} MB)")

        check("no pageerrors", not errors, str(errors[:3]) if errors else "")
        browser.close()
    finally:
        chrome.terminate()
        chrome.wait()
        shutil.rmtree(profile, ignore_errors=True)
    out["errors"] = errors
    out["failed"] = sum(1 for _, ok, _ in checks if not ok)
    return out


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--port", type=int, default=8241)
    ap.add_argument("--soak", type=float, default=60)
    ap.add_argument("--cycles", type=int, default=5)
    ap.add_argument("--only", default="live,surround")
    ap.add_argument("--out")
    args = ap.parse_args()
    server = subprocess.Popen(
        [sys.executable, "-m", "http.server", str(args.port), "--bind", "127.0.0.1"],
        cwd=HERE, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL,
    )
    results = {}
    failed = 0
    try:
        time.sleep(0.5)
        with sync_playwright() as p:
            for name in args.only.split(","):
                name = name.strip()
                if not name:
                    continue
                res = run_scenario(p, args, name, surround=(name == "surround"))
                results[name] = res
                failed += res["failed"]
    finally:
        server.terminate()
    if args.out:
        with open(args.out, "w") as f:
            json.dump(results, f, indent=1)
    return 1 if failed else 0


if __name__ == "__main__":
    sys.exit(main())
