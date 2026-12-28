#!/usr/bin/env python3
"""Spatial player gate (native/spatial, ui-core spatial/, headless Chromium).
Plays an E-AC-3 JOC file with a synthetic speaker set (no network): transport,
playlists, chain hand-over, undo, reload, memory given back.
Usage: python3 tests/spatial-player.py TRACK.m4a [--shots DIR]
"""
import argparse, os, subprocess, sys, time
from playwright.sync_api import sync_playwright

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
PORT = 8147
results = []

SET = """async () => {
  const taps = 4096, data = new Float32Array(24 * taps);
  for (let p = 0; p < 24; p++) for (let i = 0; i < taps; i++)
    data[p * taps + i] = i === 20 + p ? 1 : 0.02 * Math.exp(-i / 600) * Math.sin(i * (p + 1));
  const id = ashSpaceSelect.value;
  await persistIdbPut("kv", "spatialBrirV2", { key: "test", fs: 48000, taps, data: data.buffer });
  state.spatial = { ...(state.spatial || {}), brirSetMeta: { key: "test", fs: 48000, taps, spaceId: id, listenerName: "test", layout: "7.1.4" } };
  syncSpatialPanel();
}"""


def check(name, ok, extra=""):
    results.append(bool(ok))
    print(("PASS " if ok else "FAIL ") + name + (f" :: {extra}" if extra != "" else ""), flush=True)


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("track")
    ap.add_argument("--shots")
    args = ap.parse_args()
    server = subprocess.Popen([sys.executable, "-m", "http.server", str(PORT), "--bind", "127.0.0.1"],
                              cwd=ROOT, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    try:
        time.sleep(1)
        with sync_playwright() as p:
            browser = p.chromium.launch(args=["--autoplay-policy=no-user-gesture-required"])
            context = browser.new_context(viewport={"width": 1440, "height": 900})
            context.route("**/*", lambda r: r.continue_() if "127.0.0.1" in r.request.url else r.abort())
            page = context.new_page()
            errors = []
            page.on("pageerror", lambda e: errors.append(str(e)))
            page.on("dialog", lambda d: d.accept("Second" if d.type == "prompt" else ""))
            url = f"http://127.0.0.1:{PORT}/index.html"
            ready = "() => typeof stopSpatial === 'function' && ashSpaceSelect.options.length > 0"
            page.goto(url)
            page.wait_for_function(ready)
            page.wait_for_timeout(1500)
            page.evaluate(SET)

            def workers():
                # All workers share one script URL; the name is in the worker.
                out = []
                for w in page.workers:
                    try:
                        if w.evaluate("self.name") == "spatial":
                            out.append(w)
                    except Exception:
                        pass
                return out
            text = lambda i: page.text_content("#" + i)
            seconds = lambda: (lambda t: int(t[0]) * 60 + int(t[1]))(text("spatialTimeLabel").split(":"))
            playing = lambda: page.evaluate("!!window.__spatialPlaying")
            shot = lambda name: args.shots and page.screenshot(path=os.path.join(args.shots, name + ".png"))

            order = page.evaluate("[...document.querySelectorAll('#uiTabBar [role=tab]')].map(b => b.dataset.name)")
            check("button below Live", order == ["Graph", "Live", "Spatial", "MUSHRA"], order)
            check("nothing loaded before use", not workers() and page.evaluate(
                "!performance.getEntriesByType('resource').some(r => /openjoc|vendor\\/spatial/.test(r.name))"))
            page.click("#uiTabBtn-spatial")
            page.wait_for_timeout(300)
            check("Player drawer open by default", page.text_content("#sideDrawer h2") == "Player"
                  and page.is_visible("#sideDrawer #spatialNowTitle"))
            shot("empty")
            page.set_input_files("#spatialFileInput", args.track)
            page.wait_for_function("spatialNowChips.children.length >= 4")
            page.wait_for_timeout(300)
            check("tags and cover", text("spatialNowTitle") == "Drama" and page.is_visible("#spatialAlbumArt"),
                  f"{text('spatialNowTitle')} / {text('spatialNowArtist')} / {text('spatialNowAlbum')}")
            check("import worker gone", not workers())

            page.evaluate("audioPlayPauseBtn.click()")
            page.wait_for_timeout(700)
            page.click("#spatialPlayPauseBtn")
            page.wait_for_function("window.__spatialPlaying && /·/.test(spatialObjectsBtn.textContent)", timeout=15000)
            page.wait_for_timeout(2500)
            shot("playing")
            check("plays", seconds() >= 2, text("spatialTimeLabel"))
            check("other player paused", page.evaluate("audioEl.paused"))
            check("objects shown", "·" in text("spatialObjectsBtn"), text("spatialObjectsBtn"))
            check("sound reaches the output", page.evaluate("analyserPeak(audioEngine.analyserL)") > 0.001)
            check("joc recognised", "JOC" in text("spatialNowChips"), text("spatialNowChips"))

            page.click("[data-drawer='spatial-details']")
            page.wait_for_timeout(2200)
            stats = page.evaluate("spatialDecoderStats.innerText")
            check("decoder statistics", "Faster than real time" in stats and "Dropouts\n0" in stats, stats.replace("\n", " ")[:300])
            share = page.evaluate("bottomDrawer.offsetHeight / innerHeight")
            check("details take a third of the height", abs(share - 1 / 3) < 0.01, round(share, 3))
            shot("details")
            page.click("[data-drawer='spatial-details']")

            page.evaluate("spatialSeekRange.value = 100; spatialSeekRange.dispatchEvent(new Event('input')); spatialSeekRange.dispatchEvent(new Event('change'))")
            page.wait_for_timeout(1500)
            check("seek", 100 <= seconds() <= 103, seconds())
            page.evaluate("document.activeElement.blur()")
            page.keyboard.press("Shift+ArrowRight")
            page.wait_for_timeout(600)
            check("keyboard seek", 130 <= seconds() <= 134, seconds())
            page.keyboard.press("ArrowDown")
            check("keyboard volume", text("spatialVolumeVal") == "-2.0 dB")

            turn = lambda: page.evaluate("spatialRingTurning.width ? spatialRingTurning.toDataURL() : spatialRing.style.transform")
            before = turn()
            page.wait_for_timeout(500)
            check("menu icon turns while playing", before.startswith("data:") and turn() != before, before[:40])
            page.keyboard.press("Space")
            page.wait_for_timeout(400)
            at, before = seconds(), turn()
            page.wait_for_timeout(1200)
            check("menu icon stops when paused", turn() == before)
            check("pause keeps the place and gives the chain back", seconds() == at and not playing())
            check("space bar left the other player alone", page.evaluate("audioEl.paused"))
            page.keyboard.press("Space")
            page.wait_for_timeout(1500)
            check("resume", at <= seconds() <= at + 3 and playing(), seconds())

            spot = page.evaluate("""() => { const s = spatialSpeakerStage.getBoundingClientRect(), n = document.getElementById('spatialSpk-SR').getBoundingClientRect();
                return [n.x + n.width / 2, n.y - 12, s.x + 30, s.y + 30]; }""")
            page.mouse.click(spot[2], spot[3])
            check("a click beside the speakers does nothing", not page.is_visible("#spatialLevelRows"))
            page.mouse.click(spot[0], spot[1])
            page.wait_for_timeout(400)
            check("a click on a speaker selects it and opens its level", page.is_visible("#spatialLvl-SR") and page.evaluate(
                "[...document.querySelectorAll('.selected')].map((e) => e.id).filter((i) => i.startsWith('spatial')).join() === 'spatialSpk-SR,spatialLvl-SR' && spatialSelSpk.textContent === 'SR'"))
            shot("selected")
            page.click("#spatialLvl-FL [data-spatial=solo]")
            check("solo", page.evaluate("state.spatial.channels.FL.solo") and page.is_visible("#spatialClearSoloBtn"))
            page.wait_for_timeout(1300)
            page.evaluate("undoBtn.click()")
            page.wait_for_timeout(500)
            check("undo", page.evaluate("!state.spatial?.channels?.FL?.solo") and not page.is_visible("#spatialClearSoloBtn"))

            page.click("[data-drawer='renderer']")
            page.wait_for_timeout(200)
            shot("renderer")
            page.select_option("#spatialLayoutSelect", "5.1")
            page.wait_for_function("window.__spatialPlaying && spatialStatusLine.textContent.startsWith('5.1')")
            page.wait_for_timeout(1500)
            check("layout change goes on from the same place", at <= seconds() <= at + 12 and playing(), seconds())
            page.select_option("#spatialLayoutSelect", "7.1.4")
            page.wait_for_timeout(1000)

            page.click("#uiTabBtn-analyze")
            before = seconds()
            page.wait_for_timeout(1500)
            check("goes on in the background", playing())
            page.evaluate("audioPlayPauseBtn.click()")
            page.wait_for_timeout(600)
            check("starting the other player stops it", not playing() and not workers() and page.evaluate("!audioEl.paused"))
            page.evaluate("audioEl.pause()")

            page.click("#uiTabBtn-spatial")
            page.click("[data-drawer='playlist']")
            page.click("#spatialPlaylistNewBtn")
            check("new playlist", page.evaluate("spatialPlaylistSelect.selectedOptions[0].textContent") == "Second (0)")
            page.select_option("#spatialPlaylistSelect", "1")
            page.wait_for_timeout(900)
            page.reload()
            page.wait_for_function(ready)
            page.wait_for_function("spatialPlaylistTracks.children.length === 1", timeout=8000)
            check("library after a reload", page.evaluate("spatialPlaylistSelect.options.length") == 2 and text("spatialNowTitle") == "Drama")
            check("cover after a reload", page.is_visible("#spatialAlbumArt"))

            page.wait_for_timeout(1500)
            page.evaluate(SET)
            page.click("#spatialRepeatBtn"); page.click("#spatialRepeatBtn")
            page.click("#spatialPlayPauseBtn")
            page.wait_for_function("window.__spatialPlaying")
            page.wait_for_timeout(800)
            page.evaluate("spatialSeekRange.value = 213; spatialSeekRange.dispatchEvent(new Event('change'))")
            page.wait_for_timeout(5000)
            check("repeat one", playing() and seconds() < 10, seconds())
            page.click("#spatialRepeatBtn")
            page.evaluate("spatialSeekRange.value = 213; spatialSeekRange.dispatchEvent(new Event('change'))")
            page.wait_for_timeout(5000)
            check("ends, and gives everything back", not playing() and not workers())
            page.click(".spatial-track-remove")
            check("removing a track", page.evaluate("spatialPlaylistTracks.children.length") == 0)
            page.wait_for_timeout(900)
            keys = page.evaluate("persistIdbKeys('files')")
            check("its audio is deleted", not [k for k in keys if "spatialTrack" in k], keys)
            if args.shots:
                page.emulate_media(color_scheme="light")
                page.set_input_files("#spatialFileInput", args.track)
                page.wait_for_timeout(800)
                page.click("#spatialPlayPauseBtn")
                page.wait_for_timeout(2500)
                shot("light")
                page.set_viewport_size({"width": 390, "height": 800})
                page.wait_for_timeout(500)
                shot("phone-drawer")
                page.evaluate("document.querySelector('.drawer:not([hidden]) [data-drawer-close]')?.click()")
                page.wait_for_timeout(500)
                shot("phone")
            check("no page errors", not errors, errors[:3])
            browser.close()
    finally:
        server.terminate()
    print(f"{sum(results)}/{len(results)} passed")
    sys.exit(0 if all(results) else 1)


main()
