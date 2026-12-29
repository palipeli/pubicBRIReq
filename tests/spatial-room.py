#!/usr/bin/env python3
"""The Spatial player is never heard without the room: its speakers are generated when a
room, listener, setting or layout is chosen or before a track plays, at a low spatial
resolution too; without them nothing plays. Needs network (listener, rooms).

Usage: python3 tests/spatial-room.py TRACK.m4a [--part choose|play]   (independent parts)
"""
import argparse, os, subprocess, sys, time
from playwright.sync_api import sync_playwright

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
results = []
# Every set handed to the player's worker: samples per ear path, and the room it is for.
SPY = """(() => { window.sets = []; const post = Worker.prototype.postMessage;
  Worker.prototype.postMessage = function (m, ...rest) {
    if (m?.irs) sets.push({ cmd: m.cmd, samples: m.irs.length, room: state.spatial?.brirSetMeta?.spaceId, layout: state.spatial?.brirSetMeta?.layout });
    return post.call(this, m, ...rest); }; })();"""
SET = """([id, value]) => { const el = document.getElementById(id); el.value = value;
  for (const t of ['input', 'change']) el.dispatchEvent(new Event(t, { bubbles: true })); }"""
META = "state.spatial?.brirSetMeta || {}"


def check(name, ok, extra=""):
    results.append(bool(ok))
    print(("PASS " if ok else "FAIL ") + name + (f" :: {extra}" if not ok else ""), flush=True)


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("track")
    ap.add_argument("--part", choices=["choose", "play"], action="append")
    args = ap.parse_args()
    parts = args.part or ["choose", "play"]
    port = 8251 + (parts[0] == "play")
    server = subprocess.Popen([sys.executable, "-m", "http.server", str(port), "--bind", "127.0.0.1"],
                              cwd=ROOT, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    errors = []
    try:
        time.sleep(0.6)
        with sync_playwright() as p:
            browser = p.chromium.launch(args=["--autoplay-policy=no-user-gesture-required", "--disable-gpu"])

            def start(offline=False):
                context = browser.new_context(viewport={"width": 1440, "height": 900})
                if offline:
                    context.route("**/*", lambda r: r.continue_() if "127.0.0.1" in r.request.url else r.abort())
                page = context.new_page()
                page.on("pageerror", lambda e: errors.append(str(e)))
                page.add_init_script(SPY)
                page.goto(f"http://127.0.0.1:{port}/index.html")
                page.wait_for_function("window.state?.computed && !!window.stopSpatial")
                page.wait_for_timeout(1500)
                page.click("#uiTabBtn-spatial")
                page.set_input_files("#spatialFileInput", args.track)
                page.wait_for_function("spatialNowChips.children.length > 2")
                return page

            def put(page, name, value):
                page.evaluate(SET, [name, value])

            def wait(page, condition, timeout=15000):
                try:
                    page.wait_for_function(condition, timeout=timeout)
                    return True
                except Exception:
                    return False

            playing = "window.__spatialPlaying === true"
            if "play" in parts:
                page = start()
                check("no set at first", not page.evaluate(f"({META}).key"))
                put(page, "advSpatialRes", "0")  # has no sound for the height speakers
                put(page, "ashSpaceSelect", "AS-043")
                page.evaluate("spatialPlayPauseBtn.click()")
                check("plays", wait(page, playing), page.text_content("#spatialStatusLine"))
                first = page.evaluate("sets[0]")
                check("the first sound has the room, all 12 speakers at a low resolution too", first["cmd"] == "open" and first["room"] == "AS-043"
                      and first["layout"] == "7.1.4" and first["samples"] / 24 > 20000 and page.evaluate("advSpatialRes.value") == "0", first)
                page.evaluate("undoBtn.click()")
                page.wait_for_timeout(800)
                check("undo keeps the set", page.evaluate(f"({META}).spaceId") == "AS-043" and page.evaluate(playing))
                n = page.evaluate("sets.length")
                put(page, "ashSpaceSelect", "AS-036")
                check("another room while playing", wait(page, f"sets.length > {n} && sets.at(-1).room === 'AS-036'") and page.evaluate(playing), page.evaluate("sets"))
                n = page.evaluate("sets.length")
                put(page, "ashDirectGainSlider", "6")
                check("another setting while playing", wait(page, f"sets.length > {n}") and page.evaluate(playing))
                put(page, "spatialLayoutSelect", "22.2")
                check("a layout with more speakers", wait(page, f"{playing} && sets.at(-1).layout === '22.2' && sets.at(-1).samples / 48 > 20000"), page.evaluate("sets"))
                check("the panel is as it was", page.evaluate("[ashSpaceSelect.value, advSpatialRes.value, ashDirectGainSlider.value]") == ["AS-036", "0", "6"])
                page.evaluate("stopSpatial()")
                page.evaluate("""async () => { await persistIdbPut('kv', 'spatialBrirV2', null); sets.length = 0; }""")
                page.evaluate("spatialPlayPauseBtn.click()")
                check("a set lost from the store is made again", wait(page, f"{playing} && sets[0]?.samples / 48 > 20000"))
                page.wait_for_timeout(1500)
                page.reload()
                page.wait_for_function("window.state?.computed && !!window.stopSpatial")
                wait(page, "spatialPlaylistTracks.children.length === 1")
                page.wait_for_timeout(1500)
                page.evaluate("spatialPlayPauseBtn.click()")
                check("after a reload the saved set plays, without the datasets", wait(page, playing) and page.evaluate("sets[0].room === 'AS-036' && !window.ashDatasetsWanted"))
            if "choose" in parts:
                page = start()
                put(page, "ashSpaceSelect", "AS-043")
                check("choosing a room generates", wait(page, f"({META}).spaceId === 'AS-043'"))
                put(page, "ashSpaceSelect", "AS-003")
                page.wait_for_timeout(330)  # during the run for it
                put(page, "ashSpaceSelect", "AS-036")
                ok = wait(page, f"({META}).spaceId === 'AS-036' && spatialGenProgressWrap.classList.contains('hidden')")
                page.wait_for_timeout(1500)
                check("the last of two choices stays, in the panel, the set and the analyzer", ok and page.evaluate("ashSpaceSelect.value") == "AS-036"
                      and page.evaluate("state.brirProvenance.spaceId") == "AS-036", page.evaluate(f"[ashSpaceSelect.value, state.brirProvenance.spaceId, ({META}).spaceId]"))
                key = page.evaluate(f"({META}).key")
                put(page, "ashListenerSelect", page.evaluate("[...ashListenerSelect.options].map((o) => o.value).find((v) => v && v !== ashListenerSelect.value)"))
                check("choosing a listener generates", wait(page, f"({META}).key !== '{key}'"))
                key = page.evaluate(f"({META}).key")
                put(page, "spatialLayoutSelect", "5.1")
                page.wait_for_timeout(1500)
                check("a layout with fewer speakers uses the same set", page.evaluate(f"({META}).key") == key)
                page = start(offline=True)
                put(page, "ashSpaceSelect", "AS-043")
                page.evaluate("spatialPlayPauseBtn.click()")
                ok = wait(page, "!/^(Loading|Generating|Downloading|$)/.test(spatialStatusLine.textContent)", 20000)
                check("without the room's data nothing plays, and it says so", ok and not page.evaluate(f"{playing} || sets.length > 0"), page.text_content("#spatialStatusLine"))
                print("    " + page.text_content("#spatialStatusLine"))
            check("no page errors", not errors, errors[:3])
            browser.close()
    finally:
        server.terminate()
    print(f"{sum(results)}/{len(results)} passed")
    return 0 if all(results) else 1


if __name__ == "__main__":
    sys.exit(main())
