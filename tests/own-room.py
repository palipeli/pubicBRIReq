#!/usr/bin/env python3
"""An uploaded room file stays in use: for each generation, automatic ones and after a
reload, until it is unloaded or a catalog room is chosen; MUSHRA's rooms still come
from the catalog. Needs network (listener, rooms).

Usage: python3 tests/own-room.py
"""
import os, struct, subprocess, sys, tempfile, time
import random
from playwright.sync_api import sync_playwright

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
PORT = 8207
URL = f"http://127.0.0.1:{PORT}/index.html"
results, errors = [], []

GENERATE = """async () => { await synthesizeAsh4chBrir();
  const h = new Uint8Array(await crypto.subtle.digest('SHA-256', new Float32Array(state.brirRawChannels.flatMap((c) => [...c]))));
  return { hash: [...h.slice(0, 6)].map((x) => x.toString(16).padStart(2, '0')).join(''), file: state.brirFileName,
    space: state.brirProvenance.spaceId, slot: roomSlotLabel.textContent, unload: !unloadRoomBtn.classList.contains('hidden') }; }"""
PICK = "(id) => { ashSpaceSelect.value = id; ashSpaceSelect.dispatchEvent(new Event('change', { bubbles: true })); }"


def check(name, ok, extra=""):
    results.append(bool(ok))
    print(("PASS " if ok else "FAIL ") + name + (f" :: {extra}" if not ok else ""), flush=True)


def room(path, seed, frames=9600, rate=48000):
    """A 4-channel float WAV: a click and a decay per path."""
    r = random.Random(seed)
    data = b"".join(struct.pack("<4f", *((0.8 if i == 40 + 9 * c else 0) + 0.1 * r.uniform(-1, 1) * 0.9994 ** i for c in range(4)))
                    for i in range(frames))
    fmt = struct.pack("<HHIIHH", 3, 4, rate, rate * 16, 16, 32)
    with open(path, "wb") as f:
        f.write(b"RIFF" + struct.pack("<I", 36 + len(data)) + b"WAVEfmt " + struct.pack("<I", 16) + fmt + b"data" + struct.pack("<I", len(data)) + data)


def main():
    tmp = tempfile.TemporaryDirectory()
    a, b = os.path.join(tmp.name, "roomA.wav"), os.path.join(tmp.name, "roomB.wav")
    room(a, 1), room(b, 2)
    server = subprocess.Popen([sys.executable, "-m", "http.server", str(PORT), "--bind", "127.0.0.1"],
                              cwd=ROOT, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    try:
        time.sleep(1)
        with sync_playwright() as p:
            page = p.chromium.launch(args=["--disable-gpu"]).new_page()
            page.on("pageerror", lambda e: errors.append(str(e)))
            start = lambda: (page.goto(URL), page.wait_for_function("window.state?.computed && window.ashState"), page.wait_for_timeout(1200))
            upload = lambda f: (page.set_input_files("#ashCustomRoomInput", f),
                                page.wait_for_function(f"roomSlotLabel.textContent === '{os.path.basename(f)}'"))
            generate = lambda: page.evaluate(GENERATE)
            start()
            page.evaluate(PICK, "AS-043")
            catalog = generate()
            check("catalog room", catalog["space"] == "AS-043" and not catalog["unload"], catalog)

            upload(a)
            own = generate()
            check("Generate keeps the uploaded room", own["hash"] != catalog["hash"] and own["slot"] == "roomA.wav" and own["space"] == "roomA.wav"
                  and "roomA" in own["file"] and own["unload"], own)
            check("again", generate()["hash"] == own["hash"])
            ear = page.evaluate("ashDriverEarSelect.selectedIndex")
            page.evaluate("ashDriverEarSelect.selectedIndex = (ashDriverEarSelect.selectedIndex + 1) % ashDriverEarSelect.options.length; ashDriverEarSelect.dispatchEvent(new Event('change', { bubbles: true }))")
            page.wait_for_timeout(1500)
            page.evaluate(f"ashDriverEarSelect.selectedIndex = {ear}; ashDriverEarSelect.dispatchEvent(new Event('change', {{ bubbles: true }}))")
            page.wait_for_timeout(1500)
            check("after automatic generations", generate()["hash"] == own["hash"])
            upload(b)
            other = generate()
            check("another file replaces it", other["space"] == "roomB.wav" and other["hash"] != own["hash"], other)
            upload(a)
            check("and back", generate()["hash"] == own["hash"])

            page.wait_for_timeout(1500)
            start()
            check("there after a reload", page.text_content("#roomSlotLabel") == "roomA.wav")
            check("same BRIR after a reload", generate()["hash"] == own["hash"])

            page.evaluate(PICK, "AS-006")
            page.evaluate(PICK, "AS-043")
            back = generate()
            check("a chosen catalog room replaces it", back["hash"] == catalog["hash"] and back["slot"] == "None loaded", back)
            page.wait_for_timeout(1500)
            start()
            check("and it stays away", page.text_content("#roomSlotLabel") == "None loaded")

            upload(a)
            page.evaluate("unloadRoomBtn.click()")
            gone = generate()
            check("unload returns to the chosen room", gone["hash"] == catalog["hash"] and not gone["unload"], gone)
            check("no page errors", not errors, errors[:3])
    finally:
        server.terminate()
    print(f"{sum(results)}/{len(results)} passed")
    return 0 if all(results) else 1


if __name__ == "__main__":
    sys.exit(main())
