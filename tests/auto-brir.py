#!/usr/bin/env python3
"""Every change of room, listener or setting generates the BRIR by itself, once and with
the last settings; the session restore, filters, undo and loaded files start none.
"Export IR" saves the BRIR of the settings shown. Needs network (listeners, rooms).

Usage: python3 tests/auto-brir.py
"""
import os, struct, subprocess, sys, tempfile, time
from playwright.sync_api import sync_playwright

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
PORT = 8209
URL = f"http://127.0.0.1:{PORT}/index.html"
results, errors = [], []

# Counts the BRIRs published.
COUNT = """() => { let v = state.brirRawChannels; window.made = 0;
  Object.defineProperty(state, 'brirRawChannels', { configurable: true, enumerable: true, get: () => v, set: (x) => { if (x !== v) made++; v = x; } }); }"""
SET = """([id, value]) => { const el = document.getElementById(id);
  if (el.type === 'checkbox') el.checked = value; else el.value = value;
  for (const t of ['input', 'change']) el.dispatchEvent(new Event(t, { bubbles: true })); }"""
HASH = """async () => { const h = new Uint8Array(await crypto.subtle.digest('SHA-256', new Float32Array(state.brirRawChannels.flatMap((c) => [...c]))));
  return [...h.slice(0, 6)].map((x) => x.toString(16).padStart(2, '0')).join(''); }"""


def check(name, ok, extra=""):
    results.append(bool(ok))
    print(("PASS " if ok else "FAIL ") + name + (f" :: {extra}" if not ok else ""), flush=True)


def main():
    tmp = tempfile.TemporaryDirectory()
    wav = os.path.join(tmp.name, "mine.wav")
    data = struct.pack("<4f", 1, .1, .1, 1) + bytes(16 * 4799)
    with open(wav, "wb") as f:
        f.write(b"RIFF" + struct.pack("<I", 36 + len(data)) + b"WAVEfmt " + struct.pack("<IHHIIHH", 16, 3, 4, 48000, 768000, 16, 32)
                + b"data" + struct.pack("<I", len(data)) + data)
    server = subprocess.Popen([sys.executable, "-m", "http.server", str(PORT), "--bind", "127.0.0.1"],
                              cwd=ROOT, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    try:
        time.sleep(1)
        with sync_playwright() as p:
            page = p.chromium.launch(args=["--disable-gpu"]).new_page(viewport={"width": 1440, "height": 900})
            page.on("pageerror", lambda e: errors.append(str(e)))
            page.on("console", lambda m: print("  console:", m.text) if "failed" in m.text else None)

            def start():
                page.goto(URL)
                page.wait_for_function("window.state?.computed && window.ashState")
                page.wait_for_timeout(2500)
                page.evaluate(COUNT)

            made = lambda: page.evaluate("made")
            put = lambda name, value: page.evaluate(SET, [name, value])
            space = lambda: page.evaluate("state.brirProvenance?.spaceId")

            def one(name, act, ok=lambda: True):
                """`act` leads to exactly one new BRIR."""
                before = made()
                act()
                try:
                    page.wait_for_function("(n) => made > n", arg=before, timeout=60000)
                except Exception:
                    return check(name, False, "no BRIR")
                page.wait_for_timeout(900)
                check(name, made() == before + 1 and ok(), (made() - before, space()))

            def none(name, act, ms=2000):
                before = made()
                act()
                page.wait_for_timeout(ms)
                check(name, made() == before, made() - before)

            start()
            check("nothing is generated at start", page.evaluate("!ashDatasetsWanted && !state.brirProvenance"))
            page.click("[data-drawer=room]:visible")
            check("the button reads Export IR", page.inner_text("#ashSynthesizeBtn").strip() == "Export IR")
            page.click("[data-room-open=space]")
            one("a room picked in the list", lambda: page.click("#roomList [data-room=AS-043]"), lambda: space() == "AS-043")
            page.click("#roomBack")
            auto = page.evaluate(HASH)
            page.evaluate("async () => { ashHost.dropEdits(); await synthesizeAsh4chBrir(); }")
            check("same as a new computation", page.evaluate(HASH) == auto)

            one("LF crossover", lambda: put("ashLfXoverSlider", "90"), lambda: page.evaluate(HASH) != auto)
            one("LF crossover back to automatic", lambda: put("ashLfAutoCheck", True), lambda: page.evaluate(HASH) == auto)
            one("LF response", lambda: put("ashLfExtSelect", page.evaluate("[...ashLfExtSelect.options].find((o) => !o.selected && o.value !== 'none').value")))
            one("direct gain", lambda: put("ashDirectGainSlider", "3"))
            one("room target", lambda: put("ashRoomTargetSelect", page.evaluate("[...ashRoomTargetSelect.options].find((o) => !o.selected).value")))
            one("speaker angle", lambda: put("ashSpeakerAngleSelect", page.evaluate("[...ashSpeakerAngleSelect.options].find((o) => !o.selected && o.value !== 'custom').value")))
            one("an advanced setting", lambda: put("advTailCropDb", "-70"))
            one("listener", lambda: put("ashListenerSelect", page.evaluate("[...ashListenerSelect.options].find((o) => !o.selected).value")),
                lambda: page.evaluate("pickListener.textContent.trim() !== ''"))
            one("three rooms in a row: only the last", lambda: [put("ashSpaceSelect", r) for r in ("AS-006", "AS-036", "AS-043")], lambda: space() == "AS-043")
            drag = """async () => { const o = [...ashFlAzimSelect.options].map((x) => x.value).slice(3, 9);
              for (const v of o) { ashFlAzimSelect.value = v; ashFlAzimSelect.dispatchEvent(new Event('change', { bubbles: true })); await new Promise((r) => setTimeout(r, 60)); } }"""
            one("a dragged speaker: once, at the end", lambda: page.evaluate(drag),
                lambda: page.evaluate("state.brirProvenance.fl.azDeg === +ashFlAzimSelect.value"))
            # Changed again while the first one is being generated.
            page.evaluate("async (set) => { set = eval('(' + set + ')'); set(['ashDirectGainSlider', '5']); await new Promise((r) => setTimeout(r, 15)); set(['ashDirectGainSlider', '6']); }", SET)
            page.wait_for_timeout(2500)
            check("the last of two quick changes stays", page.evaluate("state.brirProvenance.directGainDb") == 6)
            one("next room, pressed twice", lambda: page.evaluate("roomNextBtn.click(); roomNextBtn.click()"),
                lambda: space() == page.evaluate("ashSpaceSelect.value") != "AS-043")
            none("export format", lambda: put("ashExportBitDepthSelect", "32f"))
            none("a collection with the room in it", lambda: put("ashSpaceCategorySelect", page.evaluate("ashSpaceSelect.selectedOptions[0].dataset.category")))
            put("ashSpaceCategorySelect", "all")
            none("own listener without a file", lambda: put("ashListenerTypeSelect", "user_sofa"))
            check("and no error is shown", page.evaluate("!/failed|error/i.test(toastContainer.textContent)"))
            one("back to the catalog's listener", lambda: put("ashListenerTypeSelect", "dummy"))

            def export():
                with page.expect_download(timeout=60000) as d:
                    page.evaluate(SET, ["ashSpaceSelect", "AS-006"])
                    page.click("#ashSynthesizeBtn")
                check("Export IR waits for the new BRIR", space() == "AS-006" and d.value.suggested_filename == page.evaluate("state.brirFileName")
                      and os.path.getsize(d.value.path()) > 10000, d.value.suggested_filename)
            one("change, then export", export)

            page.wait_for_timeout(1500)
            before = page.evaluate("state.brirFileName")
            page.evaluate("([set]) => { eval('(' + set + ')')(['ashSpaceSelect', 'AS-036']); undoBtn.click(); }", [SET])
            page.wait_for_timeout(3000)
            check("undo cancels a pending generation", "AS_036" not in page.evaluate("state.brirFileName") and space() != "AS-036", before)

            page.wait_for_timeout(1500)
            saved = page.evaluate(HASH)
            start()
            check("a reload keeps the BRIR and generates none", page.evaluate(HASH) == saved and made() == 0 and page.evaluate("!ashDatasetsWanted"))

            page.set_input_files("#brirFileInput", wav)
            page.wait_for_function("state.brirFileName === 'mine.wav'")
            none("the sample rate leaves a loaded file alone", lambda: put("ashSampleRateSelect", "44100"))
            one("a setting replaces it", lambda: put("ashDirectGainSlider", "1"), lambda: page.evaluate("state.sampleRate === 44100"))
            one("then the sample rate counts", lambda: put("ashSampleRateSelect", "48000"), lambda: page.evaluate("state.sampleRate === 48000"))
            page.screenshot(path=os.environ.get("SHOT", os.path.join(tmp.name, "shot.png")))
            check("no page errors", not errors, errors[:3])
    finally:
        server.terminate()
    print(f"{sum(results)}/{len(results)} passed")
    return 0 if results and all(results) else 1


if __name__ == "__main__":
    sys.exit(main())
