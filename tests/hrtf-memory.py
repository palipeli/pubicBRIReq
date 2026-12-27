#!/usr/bin/env python3
"""Memory of the tab with a personal HRTF (a SOFA file of 30 MB or more), stage by
stage: upload, generation, live input, reload, a look at the Room panel.

Gates: looking at the Room panel after a reload loads nothing; the impulse
responses are gone 12 s after a generation; the tab is then under --limit MB, and
after a reload under --settled MB. macOS only (footprint).

Usage: python3 tests/hrtf-memory.py FILE.sofa [--root DIR] (network: the room)
"""
import argparse, importlib.util, os, shutil, subprocess, sys, tempfile, time
from playwright.sync_api import sync_playwright

HERE = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
spec = importlib.util.spec_from_file_location("tab_memory", f"{HERE}/tests/tab-memory.py")
memory = importlib.util.module_from_spec(spec); spec.loader.exec_module(memory)
usage = memory.usage
STATE = "[ashState.loadedListenerSofa ? !!ashState.loadedListenerSofa.irFlat : null, !!ashDatasetsWanted]"


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("sofa")
    ap.add_argument("--root", default=HERE)
    ap.add_argument("--port", type=int, default=8201)
    ap.add_argument("--limit", type=int, default=250)
    ap.add_argument("--settled", type=int, default=150)
    args = ap.parse_args()
    server = subprocess.Popen([sys.executable, "-m", "http.server", str(args.port), "--bind", "127.0.0.1"],
                              cwd=args.root, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    profile, errors, failed = tempfile.mkdtemp(prefix="hrtf-memory-"), [], []
    try:
        time.sleep(0.5)
        with sync_playwright() as p:
            ctx = p.chromium.launch_persistent_context(profile, headless=True, channel="chromium", viewport={"width": 1440, "height": 800}, device_scale_factor=2, args=[
                "--autoplay-policy=no-user-gesture-required", "--use-fake-device-for-media-stream", "--use-fake-ui-for-media-stream",
                "--enable-gpu-rasterization", "--use-angle=metal", "--mute-audio"])
            page = ctx.pages[0]
            page.on("pageerror", lambda e: errors.append(str(e)))

            def renderer():
                pids = [int(x) for x in subprocess.run(["pgrep", "-f", f"type=renderer.*{profile}"], capture_output=True, text=True).stdout.split()]
                before = {x: usage.counters(x)[0] for x in pids}
                page.evaluate("() => { const t = performance.now(); while (performance.now() - t < 500); }")
                return max(pids, key=lambda x: usage.counters(x)[0] - before[x])

            def stage(name, wait, ok=None):
                page.wait_for_timeout(wait * 1000)
                used, state = memory.footprint(pid)["total"], page.evaluate(STATE)
                good = ok is None or ok(used, *state)
                print("    " if ok is None else "PASS" if good else "FAIL", f"{name}: {used} MB, HRTF held {state[0]}, datasets wanted {state[1]}", flush=True)
                if not good:
                    failed.append(name)

            url = f"http://127.0.0.1:{args.port}/index.html"
            page.goto(url); page.wait_for_timeout(2500)
            page.reload(); page.wait_for_timeout(3000)
            pid = renderer()
            page.evaluate("""() => { loadFactoryPreset(); ashListenerTypeSelect.value = 'user_sofa';
                ashListenerTypeSelect.dispatchEvent(new Event('change', { bubbles: true })); }""")
            usage.pick_file(page, "#ashUserSofaInput", args.sofa)
            page.wait_for_function("ashState.loadedListenerSofa?.loadedListenerKey?.startsWith('user|')", timeout=60000)
            stage("HRTF uploaded", 1)
            page.evaluate("""async () => { ashSpaceSelect.value = 'AS-036'; ashSpaceSelect.dispatchEvent(new Event('change', { bubbles: true }));
                await synthesizeAsh4chBrir(); startLiveInput(); }""")
            page.wait_for_function("state.brirLoaded && liveRoutingState.active", timeout=60000)
            stage("generated, live input", 1)
            stage("18 s later", 17, lambda used, held, _: not held and used < args.limit)
            page.evaluate("ashDirectGainSlider.value = '1'")
            page.evaluate("synthesizeAsh4chBrir()")
            stage("edited, 18 s later", 18, lambda used, held, _: not held and used < args.limit)
            page.reload(); page.wait_for_timeout(5000)
            pid = renderer()
            page.wait_for_function("liveRoutingState.active && state.brirLoaded")
            stage("reloaded, live input", 15, lambda used, held, wanted: held is None and not wanted and used < args.settled)
            page.evaluate("""() => { for (const kind of ['pointerdown', 'focusin'])
                document.querySelector('[data-drawer-panel=room]').dispatchEvent(new Event(kind, { bubbles: true })); }""")
            stage("looked at the Room panel", 4, lambda used, held, wanted: held is None and not wanted and used < args.settled)
            ctx.close()
    finally:
        server.terminate()
        shutil.rmtree(profile, ignore_errors=True)
    if errors:
        print("errors", errors)
    return 1 if errors or failed else 0


if __name__ == "__main__":
    sys.exit(main())
