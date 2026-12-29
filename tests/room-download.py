#!/usr/bin/env python3
"""A room being downloaded is shown in the progress bars of the Room panel and of the
Spatial player, with its size; the file arrives unchanged, and one that is already in the
browser shows no download. The finished bar stays for a while with the time to fetch and
to render, instead of a toast. Needs network (rooms), throttled to 3 MB/s.

Usage: python3 tests/room-download.py
"""
import os, re, subprocess, sys, time
from playwright.sync_api import sync_playwright

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
PORT = 8253
results, errors = [], []
WATCH = """() => { window.filled = []; document.addEventListener('animationstart', (e) => { if (e.animationName.startsWith('bar-fill')) filled.push(e.target.id); });
  window.seen = []; const at = () => { for (const [w, l, s, b] of [['ashSynthProgressWrap', 'ashSynthStageText', 'ashSynthTimerText', 'ashSynthProgressBar'],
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
                shares = [(float(m[1]), float(r[3].rstrip("%"))) for r in loads if (m := re.search(r"\((\d+)%\)", r[2]))]
                check(f"{name}: the bar is as long as the share received", len(shares) >= 3 and all(abs(a - b) <= 1 for a, b in shares), shares)
                after = [float(r[3].rstrip("%")) for r in rows if r[0] == wrap][rows and max(i for i, r in enumerate([r for r in rows if r[0] == wrap]) if r in loads):]
                check(f"{name}: and never goes back after it", after == sorted(after) and wrap.replace("Wrap", "Bar") not in page.evaluate("filled"), after)
            print("      " + "\n      ".join("  ".join(r[1:]) for r in rows if r[0].startswith("ash")))
            hidden = "[ashSynthProgressWrap, spatialGenProgressWrap].every((e) => e.classList.contains('hidden') || getComputedStyle(e).display === 'none')"
            same = page.evaluate("""async () => { const data = await (await fetch(performance.getEntriesByType('resource').map((r) => r.name).find((n) => n.endsWith('AS-036.npy')))).arrayBuffer();
                const head = 10 + new DataView(data).getUint16(8, true), all = new Float32Array(data.slice(head)), s = ashState.loadedRoomIr.sectors ?? ashState.loadedRoomIr.channels.map((c) => [c]);
                const n = s[0][0].length; return s[0][0].every((v, i) => v === all[i]) && (!ashState.loadedRoomIr.sectors || s.at(-1)[1].every((v, i) => v === all[13 * n + i])); }""")
            check("the file arrived unchanged", same)
            result = page.evaluate("[ashSynthStageText.textContent, ashSynthTimerText.textContent, spatialGenProgressLabel.textContent, spatialGenProgressPct.textContent]")
            took = r"fetch ([\d.]+) (m?s) · render ([\d.]+) (m?s)"
            fetch = [float(m[1]) * (1000 if m[2] == "s" else 1) for m in (re.fullmatch(took, result[1]), re.fullmatch(took, result[3])) if m]
            check("both stay with the result and its times", not page.evaluate(hidden) and result[0].startswith("BRIR ready · ")
                  and result[2] == "Speakers ready · AS-036 · 7.1.4" and len(fetch) == 2 and all(900 < f < 6000 for f in fetch), result)
            print("     ", result)
            if os.environ.get("SHOTS"):
                page.screenshot(path=os.path.join(os.environ["SHOTS"], "done-spatial.png"))
            check("no toast repeats the bar", not page.evaluate("toastContainer.children.length"), page.evaluate("toastContainer.innerText"))
            page.wait_for_timeout(6500)
            check("the bars go afterwards", page.evaluate(hidden))
            page.evaluate("""() => { spatialLayoutSelect.value = '9.1.6'; spatialLayoutSelect.dispatchEvent(new Event('change', { bubbles: true })); }""")
            page.wait_for_function("state.spatial.brirSetMeta.layout === '9.1.6'", timeout=20000)
            page.wait_for_timeout(300)
            check("the Spatial bar fills up for an instant set", page.evaluate("filled") == ["spatialGenProgressBar"], page.evaluate("filled"))
            page.click("#uiTabBtn-analyze")
            page.evaluate("document.querySelector('[data-drawer=room]')?.click()")
            pick("AS-043", "download-room.png")
            check("in view, the bar replaces the toasts", page.evaluate("ashSynthProgressWrap.getClientRects().length > 0 && !toastContainer.children.length"),
                  page.evaluate("toastContainer.innerText"))
            page.evaluate("filled.length = 0")
            page.evaluate("""() => { ashDirectGainSlider.value = '4'; for (const t of ['input', 'change']) ashDirectGainSlider.dispatchEvent(new Event(t, { bubbles: true })); }""")
            page.wait_for_timeout(700)
            page.evaluate("""() => { ashDirectGainSlider.value = '5'; for (const t of ['input', 'change']) ashDirectGainSlider.dispatchEvent(new Event(t, { bubbles: true })); }""")
            page.wait_for_timeout(700)
            check("the bar fills up for each of two instant edits", page.evaluate("filled") == ["ashSynthProgressBar"] * 2, page.evaluate("filled"))
            check("an edit that loads nothing says so", re.fullmatch(r"fetch 0 ms · render \d+ ms", page.text_content("#ashSynthTimerText")), page.text_content("#ashSynthTimerText"))
            if os.environ.get("SHOTS"):
                page.screenshot(path=os.path.join(os.environ["SHOTS"], "done-room.png"))
            check("a room already here shows no download", not [r for r in pick("AS-036") if r[1].startswith("Downloading")])
            page.click("#uiTabBtn-live")
            pick("AS-043")
            check("without a bar in sight a toast has the result", re.search(r"BRIR ready · [\d,]+ samples · fetch .* · render ", page.evaluate("toastContainer.innerText")), page.evaluate("toastContainer.innerText"))
            check("no page errors", not errors, errors[:3])
    finally:
        server.terminate()
    print(f"{sum(results)}/{len(results)} passed")
    return 0 if all(results) else 1


if __name__ == "__main__":
    sys.exit(main())
