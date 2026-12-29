#!/usr/bin/env python3
"""What the page builds only when it is needed (memory, see tests/live-memory.py) works
as if it had been there all along: rows of the EQ cards, the room list, and the angles of
the surround speakers.

Usage: python3 tests/on-demand.py [--root DIR]
"""
import argparse, os, subprocess, sys, time
from playwright.sync_api import sync_playwright

HERE = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
ap = argparse.ArgumentParser()
ap.add_argument("--root", default=HERE)
ap.add_argument("--port", type=int, default=8241)
args = ap.parse_args()
failed, errors = [], []


def check(name, good, detail=""):
    print("PASS" if good else "FAIL", name, "" if good else detail)
    if not good:
        failed.append(name)


CARDS = """() => [...document.querySelectorAll('#effeTuneWorkbenchContainer [data-stage]')].map((c) => ({
  stage: Number(c.dataset.stage), rows: c.querySelectorAll('tbody tr').length, height: c.offsetHeight }))"""
SHOWN = """(i) => Array.from({ length: 15 }, (_, b) => { const v = (k) => document.getElementById(`peq-${k}-${i}-${b}`);
  return [v('en').checked, v('type').value, Number(v('freq').value), Number(v('gain').value), Number(v('q').value)]; })"""
KEPT = """(i) => { const p = state.preset.pipeline[i].parameters;
  return Array.from({ length: 15 }, (_, b) => [!!p['e' + b], p['t' + b], p['f' + b], p['g' + b], p['q' + b]]); }"""


def same(shown, kept):
    return all(a[0] == b[0] and a[1] == b[1] and abs(a[2] - b[2]) <= 0.5 and abs(a[3] - b[3]) < 0.006 and abs(a[4] - b[4]) < 0.0006 for a, b in zip(shown, kept))


server = subprocess.Popen([sys.executable, "-m", "http.server", str(args.port), "--bind", "127.0.0.1"], cwd=args.root, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
try:
    time.sleep(0.5)
    with sync_playwright() as p:
        browser = p.chromium.launch(channel="chromium")
        page = browser.new_page(viewport={"width": 1440, "height": 860})
        page.on("pageerror", lambda e: errors.append(str(e)))
        page.goto(f"http://127.0.0.1:{args.port}/index.html"); page.wait_for_timeout(2000)
        page.evaluate("loadFactoryPreset()"); page.wait_for_timeout(1200)

        # EQ cards
        cards = page.evaluate(CARDS)
        check("only the cards near the visible part have rows", [c["rows"] for c in cards] == [15] + [0] * (len(cards) - 1), cards)
        check("cards are as high without rows", len({c["height"] for c in cards}) == 1, cards)
        last = cards[-1]["stage"]
        page.evaluate("(i) => { updatePeqBand(i, 4, 'g', -7.25); updatePeqBand(i, 4, 't', 'hs'); }", last)
        page.evaluate("""() => { const cards = document.querySelectorAll('#effeTuneWorkbenchContainer [data-stage]'); cards[cards.length - 1].scrollIntoView(); }""")
        page.wait_for_function("(i) => document.getElementById(`peq-row-${i}-14`)", arg=last)
        shown = page.evaluate(SHOWN, last)
        check("a card scrolled to shows the preset, with edits made before", same(shown, page.evaluate(KEPT, last)) and shown[4][1] == "hs" and shown[4][3] == -7.25, shown[4])
        page.fill(f"#peq-gain-{last}-2", "3.5")
        check("its rows edit the preset", page.evaluate("(i) => state.preset.pipeline[i].parameters.g2", last) == 3.5)
        page.evaluate("(i) => updatePeqBand(i, 3, 'g', 1.5)", last)
        check("edits elsewhere show in its rows", float(page.input_value(f"#peq-gain-{last}-3")) == 1.5)
        for card in page.evaluate(CARDS):
            page.evaluate("(i) => document.querySelector(`#effeTuneWorkbenchContainer [data-stage='${i}']`).scrollIntoView()", card["stage"])
            page.wait_for_function("(i) => document.getElementById(`peq-row-${i}-14`)", arg=card["stage"])
        after = page.evaluate(CARDS)
        check("the height stays when the rows come", [c["height"] for c in after] == [c["height"] for c in cards], after)
        check("all cards show the preset", all(same(page.evaluate(SHOWN, c["stage"]), page.evaluate(KEPT, c["stage"])) for c in after))
        page.click("#undoBtn"); page.wait_for_timeout(800)
        rows = [c["rows"] for c in page.evaluate(CARDS)]
        check("cards built anew keep their rows", all(rows), rows)

        # Room list
        check("no room list before it is opened", page.evaluate("roomList.children.length") == 0)
        page.evaluate("document.querySelector('[data-room-open=space]').click()"); page.wait_for_timeout(200)
        rooms = page.evaluate("[roomList.children.length, ashSpaceSelect.options.length, roomList.querySelector('[aria-selected=true]')?.dataset.room, ashSpaceSelect.value]")
        check("opened, it has every room and the chosen one", rooms[0] == rooms[1] > 100 and rooms[2] == rooms[3], rooms)
        page.evaluate("roomSearch.value = 'AS-043'; roomSearch.dispatchEvent(new Event('input', { bubbles: true }))")
        check("the search works", page.evaluate("[...roomList.children].filter((r) => !r.hidden).length") == 1)

        # Surround
        page.evaluate("document.querySelector('[data-drawer-tab=surround], #upmix71Tab')?.click(); document.querySelector('[data-drawer-panel=surround]').hidden = false")
        page.wait_for_timeout(200)
        want = page.evaluate("Object.fromEntries(['FL', 'SL', 'RR'].map((s) => [s, [state.upmix71.channels[s].azimuthDeg, state.upmix71.channels[s].elevationDeg]]))")
        got = page.evaluate("Object.fromEntries(['FL', 'SL', 'RR'].map((s) => [s, [Number(document.getElementById('upmix71Az_' + s).value), Number(document.getElementById('upmix71El_' + s).value)]]))")
        check("speakers show their angles", want == got, (want, got))
        page.focus("#upmix71Az_SL")
        check("a used select offers every angle and keeps its value", page.evaluate("[upmix71Az_SL.options.length, Number(upmix71Az_SL.value)]") == [72, want["SL"][0]])
        page.select_option("#upmix71Az_SL", "-110")
        check("a chosen angle is taken over", page.evaluate("state.upmix71.channels.SL.azimuthDeg") == -110)
        page.focus("#upmix71El_FL")
        page.select_option("#upmix71El_FL", "20")
        check("and an elevation", page.evaluate("[upmix71El_FL.options.length, state.upmix71.channels.FL.elevationDeg]") == [25, 20])
        page.evaluate("upmix71LayoutPresetSelect.value = 'wide'; upmix71LayoutPresetSelect.dispatchEvent(new Event('change', { bubbles: true }))")
        page.wait_for_timeout(200)
        check("a layout shows in used and unused selects", page.evaluate("[upmix71Az_SL.value, upmix71Az_FL.value, upmix71Az_FR.value]") == ["-90", "-45", "45"], page.evaluate("[upmix71Az_SL.value, upmix71Az_FL.value, upmix71Az_FR.value]"))
        page.wait_for_timeout(2500); page.evaluate("upmix71Az_RR.focus()"); page.select_option("#upmix71Az_RR", "150"); page.wait_for_timeout(2500)
        page.reload(); page.wait_for_timeout(3500)
        kept = page.evaluate("[upmix71Az_RR.value, upmix71Az_FL.value, state.upmix71.channels.RR.azimuthDeg, upmix71Az_RR.options.length, JSON.parse(localStorage.getItem('pubic.settings.v1')).controls.upmix71Az_RR.v]")
        check("angles come back after a reload", kept == ["150", "-45", 150, 1, "150"], kept)
        browser.close()
finally:
    server.terminate()
check("no page errors", not errors, errors)
sys.exit(1 if failed else 0)
