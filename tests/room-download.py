#!/usr/bin/env python3
"""A room being downloaded is shown in the progress bars of the Room panel and of the
Spatial player, with its size; the file arrives unchanged, and one that is already in the
browser shows no download. Needs network (rooms), throttled to 3 MB/s.

Usage: python3 tests/room-download.py
"""
import os, re, subprocess, sys, time
from playwright.sync_api import sync_playwright

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
PORT = 8253
results, errors = [], []
WATCH = """() => { window.seen = []; const at = () => { for (const [w, l, s, b] of [['ashSynthProgressWrap', 'ashSynthStageText', 'ashSynthTimerText', 'ashSynthProgressBar'],
    ['spatialGenProgressWrap', 'spatialGenProgressLabel', 'spatialGenProgressPct', 'spatialGenProgressBar']]) {
    const row = [w, document.getElementById(l).textContent, document.getElementById(s).textContent, document.getElementById(b).style.width].join('|');
    if (!document.getElementById(w).classList.contains('hidden') && seen.at(-1) !== row) seen.push(row); } requestAnimationFrame(at); }; at(); }"""
PICK = """(id) => { ashSpaceSelect.value = id; ashSpaceSelect.dispatchEvent(new Event('change', { bubbles: true })); }"""


def check(name, ok, extra=""):
    results.append(bool(ok))
    print(("PASS " if ok else "FAIL ") + name + (f" :: {extra}" if not ok else ""), flush=True)


def main():
    server = subprocess.Popen([sys.executable, "-m", "http.server", str(PORT), "--bind", "127.0.0.1"],
                              cwd=ROOT, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    try:
        time.sleep(0.6)
        with sync_playwright() as p:
            context = p.chromium.launch(args=["--disable-gpu"]).new_context(viewport={"width": 1440, "height": 900})
            page = context.new_page()
            page.on("pageerror", lambda e: errors.append(str(e)))
            page.goto(f"http://127.0.0.1:{PORT}/index.html")
            page.wait_for_function("window.state?.computed && window.ashState")
            page.wait_for_timeout(2000)
            page.evaluate("wantAshDatasets()")  # the listener, so that only rooms are measured
            page.wait_for_timeout(1000)
            cdp = context.new_cdp_session(page)
            cdp.send("Network.enable")
            cdp.send("Network.emulateNetworkConditions", {"offline": False, "latency": 50, "downloadThroughput": 3e6, "uploadThroughput": 1e6})
            page.click("#uiTabBtn-spatial")
            page.evaluate(WATCH)

            def pick(room, shot=None):
                page.evaluate("seen.length = 0")
                page.evaluate(PICK, room)
                page.wait_for_timeout(200)
                if shot and os.environ.get("SHOTS"):
                    page.wait_for_timeout(400)
                    page.screenshot(path=os.path.join(os.environ["SHOTS"], shot))
                page.wait_for_function("(id) => state.brirProvenance?.spaceId === id && (window.__uiActiveTab !== 'spatial' || state.spatial?.brirSetMeta?.spaceId === id)", arg=room, timeout=20000)
                page.wait_for_timeout(700)
                return [r.split("|") for r in page.evaluate("seen")]

            page.click("[data-drawer='renderer']")
            rows = pick("AS-036", "download-spatial.png")
            for wrap, name in (("ashSynthProgressWrap", "Room panel"), ("spatialGenProgressWrap", "Spatial player")):
                loads = [r for r in rows if r[0] == wrap and r[1] == "Downloading room AS-036…"]
                sizes = [float(re.match(r"[\d.]+", r[2])[0]) for r in loads if r[2] != "connecting"]
                check(f"{name}: the download is shown with a growing size", len(sizes) >= 3 and sizes == sorted(sizes) and sizes[-1] > 1, loads[:3])
            print("      " + "\n      ".join("  ".join(r[1:]) for r in rows if r[0].startswith("ash")))
            hidden = "[ashSynthProgressWrap, spatialGenProgressWrap].every((e) => e.classList.contains('hidden') || getComputedStyle(e).display === 'none')"
            check("the bars go afterwards", page.evaluate(hidden))
            same = page.evaluate("""async () => { const data = await (await fetch(performance.getEntriesByType('resource').map((r) => r.name).find((n) => n.endsWith('AS-036.npy')))).arrayBuffer();
                const head = 10 + new DataView(data).getUint16(8, true), all = new Float32Array(data.slice(head)), s = ashState.loadedRoomIr.sectors ?? ashState.loadedRoomIr.channels.map((c) => [c]);
                const n = s[0][0].length; return s[0][0].every((v, i) => v === all[i]) && (!ashState.loadedRoomIr.sectors || s.at(-1)[1].every((v, i) => v === all[13 * n + i])); }""")
            check("the file arrived unchanged", same)
            page.click("#uiTabBtn-analyze")
            page.evaluate("document.querySelector('[data-drawer=room]')?.click()")
            pick("AS-043", "download-room.png")
            check("a room already here shows no download", not [r for r in pick("AS-036") if r[1].startswith("Downloading")])
            check("no page errors", not errors, errors[:3])
    finally:
        server.terminate()
    print(f"{sum(results)}/{len(results)} passed")
    return 0 if all(results) else 1


if __name__ == "__main__":
    sys.exit(main())
