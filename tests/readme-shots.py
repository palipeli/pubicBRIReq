#!/usr/bin/env python3
"""Retakes the README screenshots (media/readme/) from the current build:
analyzer, Room drawer, Live tab while recording, MUSHRA deck and results.
Input device and MUSHRA scores are test values. Also writes the response
curves the link-preview card draws (--curves, see tests/social-card.py).

Usage: python3 tests/readme-shots.py [--only graph,room,live,mushra] [--curves FILE]
"""
import argparse, io, json, os, subprocess, sys, time
from PIL import Image
from playwright.sync_api import sync_playwright

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
OUT = os.path.join(ROOT, "media", "readme")
SUITE = os.path.join(ROOT, "test_suite")
PORT = 8173


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--only", default="graph,room,live,mushra")
    ap.add_argument("--curves")
    args = ap.parse_args()
    want = args.only.split(",")
    files = {k: next(os.path.join(SUITE, f) for f in sorted(os.listdir(SUITE)) if f.startswith(k))
             for k in ("BRIR", "Truthear")}
    server = subprocess.Popen([sys.executable, "-m", "http.server", str(PORT), "--bind", "127.0.0.1"],
                              cwd=ROOT, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    errors = []
    try:
        time.sleep(0.8)
        with sync_playwright() as p:
            browser = p.chromium.launch(channel="chromium", args=[
                "--autoplay-policy=no-user-gesture-required", "--use-fake-device-for-media-stream",
                "--use-fake-ui-for-media-stream"])
            page = browser.new_context(viewport={"width": 1440, "height": 860}, device_scale_factor=2,
                                       color_scheme="dark").new_page()
            page.on("pageerror", lambda e: errors.append(str(e)))
            page.goto(f"http://127.0.0.1:{PORT}/index.html"); page.wait_for_timeout(2500)
            page.evaluate("document.querySelector('.intro-x')?.click(); loadFactoryPreset()")
            page.set_input_files("#iemFileInput", files["Truthear"])
            page.set_input_files("#brirFileInput", files["BRIR"])
            page.wait_for_function("state.brirLoaded && state.iemLoaded"); page.wait_for_timeout(1500)
            if args.curves:
                with open(args.curves, "w") as f:
                    json.dump(page.evaluate("""() => { const c = state.computed, a = (v) => Array.from(v || []);
                        return { finalL: a(c.finalL), finalR: a(c.finalR), target: a(c.targetCurve), keys: Object.keys(c) }; }"""), f)

            def shot(name):
                page.wait_for_timeout(5500)  # toasts gone
                image = Image.open(io.BytesIO(page.screenshot())).convert("RGB")
                image.resize((1920, 1147), Image.LANCZOS).save(os.path.join(OUT, name), quality=90, method=6)

            def drawer(name):
                page.evaluate("""(n) => { const b = document.querySelector(`[data-drawer="${n || 'files'}"]`);
                    const open = document.querySelector('[data-drawer][aria-expanded="true"]');
                    if (n ? b !== open : open) (n ? b : open).click(); }""", name)

            if "graph" in want:
                drawer(None)
                page.evaluate("toggleAudioPlayPause(); audioEl.currentTime = 38")
                shot("graph.webp")
                page.evaluate("toggleAudioPlayPause()")
            if "room" in want:
                drawer("room")
                shot("ash-studio.webp")
                drawer(None)
            if "live" in want:
                page.evaluate("document.getElementById('uiTabBtn-live').click(); startLiveInput()")
                page.wait_for_timeout(1500)
                page.click("#recToggleBtn")
                shot("live-tab.webp")
                page.click("#recToggleBtn")
                page.evaluate("stopLiveInput()")
            if "mushra" in want:
                page.evaluate("document.getElementById('uiTabBtn-mushra').click()")
                page.click("#mushraGenerateBtn")
                page.wait_for_function("document.querySelectorAll('#mushraStudioSection input[type=range]').length >= 8", timeout=90000)
                # Test scores: the hidden reference first, the anchor last.
                page.evaluate("""() => { const rest = [81, 72, 57, 47, 41, 38, 33, 29, 24, 18]; let n = 0;
                    for (const s of mushraState.stimuli) s.score = /Hidden Reference/.test(s.name) ? 94 : /Anchor/.test(s.name) ? 4 : rest[n++ % 10];
                    renderMushraDeck(); }""")
                shot("mushra-deck.webp")
                page.click("#mushraRevealBtn")
                page.wait_for_timeout(500)
                page.evaluate("document.querySelector('#mushraResultsPanel table').scrollIntoView({ block: 'start' })")
                shot("mushra-results.webp")
            browser.close()
    finally:
        server.terminate()
    print("page errors:", errors)
    return 1 if errors else 0


if __name__ == "__main__":
    sys.exit(main())
