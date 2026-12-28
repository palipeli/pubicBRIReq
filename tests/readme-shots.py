#!/usr/bin/env python3
"""Retakes the README screenshots (media/readme/) from the current build:
analyzer, Room drawer, Live tab while recording, MUSHRA deck and results, and
with --tracks (E-AC-3 JOC files; the first one plays) the Spatial player, whose
room set is generated from the ASH data (network).
Input device and MUSHRA scores are test values. Also writes the response
curves the link-preview card draws (--curves, see tests/social-card.py).

Usage: python3 tests/readme-shots.py [--only graph,room,live,mushra,spatial]
       [--curves FILE] [--tracks FILE.m4a ...]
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
    ap.add_argument("--tracks", nargs="+")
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
                # Test scores: the hidden reference first, the anchor last. The names show only
                # after revealing, so the blind titles are put back for the picture.
                page.click("#mushraRevealBtn")
                page.evaluate("""() => { const rest = [81, 72, 57, 47, 41, 38, 33, 29, 24, 18]; let n = 0;
                    document.querySelectorAll('#mushraDeckGrid .lg-subcard').forEach((card, i) => {
                      const title = card.querySelector('.truncate'), name = title.textContent, slider = card.querySelector('input[type=range]');
                      slider.value = /Hidden Reference/.test(name) ? 94 : /Anchor/.test(name) ? 4 : rest[n++ % 10];
                      slider.dispatchEvent(new Event('input', { bubbles: true }));
                      title.textContent = 'Blind Stimulus ' + 'ABCDEFGHIJKL'[i];
                      card.querySelector('p')?.remove();
                    }); }""")
                shot("mushra-deck.webp")
                page.click("#mushraRevealBtn")
                page.wait_for_timeout(500)
                page.evaluate("document.querySelector('#mushraResultsPanel table').scrollIntoView({ block: 'start' })")
                shot("mushra-results.webp")
            if "spatial" in want:
                page.evaluate("""() => { document.getElementById('uiTabBtn-spatial').click();
                    ashSpaceSelect.value = 'AS-043'; ashSpaceSelect.dispatchEvent(new Event('change', { bubbles: true })); }""")
                page.wait_for_timeout(3000)
                page.evaluate("spatialGenerateBtn.click()")
                page.wait_for_function("/taps at/.test(spatialBrirMeta.textContent)", timeout=90000)
                for track in args.tracks:  # one by one keeps the order
                    page.set_input_files("#spatialFileInput", track)
                    page.wait_for_timeout(2500)
                page.wait_for_function("spatialNowChips.children.length > 2")
                page.evaluate("spatialPlayPauseBtn.click()")
                page.wait_for_function("window.__spatialPlaying && /·/.test(spatialObjectsBtn.textContent)", timeout=30000)
                page.evaluate("spatialSeekRange.value = 100; for (const t of ['input', 'change']) spatialSeekRange.dispatchEvent(new Event(t, { bubbles: true }))")
                drawer("playlist")
                shot("spatial.webp")
                drawer("renderer")
                drawer("spatial-details")
                shot("spatial-details.webp")
            browser.close()
    finally:
        server.terminate()
    print("page errors:", errors)
    return 1 if errors else 0


if __name__ == "__main__":
    sys.exit(main())
