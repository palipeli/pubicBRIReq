#!/usr/bin/env python3
"""A start with a stored BRIR uses its stored curves and prepared impulse response: it
does not load ash-core, and everything is bit for bit what a new analysis gives. Changed
settings, another BRIR or another build of the page are analyzed as before.

Usage: python3 tests/start-kept.py [--root DIR]
"""
import argparse, os, shutil, subprocess, sys, tempfile, time
from playwright.sync_api import sync_playwright

HERE = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
ap = argparse.ArgumentParser()
ap.add_argument("--root", default=HERE)
ap.add_argument("--port", type=int, default=8251)
args = ap.parse_args()
failed, errors, asked = [], [], []
BRIR = next(f for f in os.listdir(f"{HERE}/test_suite") if f.startswith("BRIR"))


def check(name, good, detail=""):
    print("PASS" if good else "FAIL", name, "" if good else detail)
    if not good:
        failed.append(name)


# Everything the graph, the panel and the convolver take from the BRIR.
RESULT = """async () => {
  flushBrirAnalysis();
  const hash = async (list) => { const all = new Blob(list.map((a) => a.slice()));
    return [...new Uint8Array(await crypto.subtle.digest('SHA-256', await all.arrayBuffer()))].map((b) => b.toString(16).padStart(2, '0')).join('').slice(0, 24); };
  const s = state.brirGridSpectra, spectra = ['LL', 'LR', 'RL', 'RR'].flatMap((p) => [s[p].re, s[p].im, s[p].magSq]);
  const ir = audioEngine.activeBranch.irInfo.channels;
  return { spectra: await hash(spectra), ir: await hash([...ir]), taps: ir[0].length, raw: await hash([...state.brirRawChannels]),
    telemetry: JSON.stringify(state.brirTelemetry), fft: state.brirFftSize, hint: brirAutoMapHint.textContent, badge: fftStatusBadge.textContent,
    shown: [telItd, telIld, telC50, telGain1k, telBinRes, telRt60].map((e) => e.textContent).join(), prepared: state.brirPreparedFromPreset,
    card: brirTelemetryCard.classList.contains('hidden'), name: state.brirFileName, engine: audioEngine.engineInfo.kind }; }"""
STORED = """() => new Promise((ok) => { const open = indexedDB.open('pubicBriqPersistV1');
  open.onsuccess = () => { const get = open.result.transaction('kv').objectStore('kv').get('brirReadyV1');
    get.onsuccess = () => { open.result.close(); ok(get.result ? [get.result.blob, get.result.spectraOf, get.result.impulseOf] : null); }; }; })"""
SET = "([id, v]) => { const el = document.getElementById(id); el.value = v; el.dispatchEvent(new Event('change', { bubbles: true })); }"

server = subprocess.Popen([sys.executable, "-m", "http.server", str(args.port), "--bind", "127.0.0.1"], cwd=args.root, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
profile = tempfile.mkdtemp(prefix="start-kept-")
try:
    time.sleep(0.5)
    with sync_playwright() as p:
        ctx = p.chromium.launch_persistent_context(profile, headless=True, channel="chromium", args=[
            "--autoplay-policy=no-user-gesture-required", "--use-fake-device-for-media-stream", "--use-fake-ui-for-media-stream"])
        page = ctx.pages[0]
        page.on("pageerror", lambda e: errors.append(str(e)))
        page.on("request", lambda r: asked.append(r.url) if "ash-core" in r.url else None)

        def ready():
            page.wait_for_function("liveRoutingState.active && state.brirLoaded && audioEngine.activeBranch?.irInfo?.channels && audioEngine.engineInfo?.kind === 'worklet'", timeout=30000)

        def restart():
            asked.clear()
            page.reload(); ready(); page.wait_for_timeout(1500)

        page.goto(f"http://127.0.0.1:{args.port}/index.html"); page.wait_for_timeout(2500)
        page.evaluate("loadFactoryPreset()"); page.wait_for_timeout(800)
        page.evaluate("""async (name) => { const b = await (await fetch(encodeURI('test_suite/' + name))).arrayBuffer();
            await handleBrirFiles([new File([b], name, { type: 'audio/wav' })]); startLiveInput(); }""", BRIR)
        ready(); page.wait_for_timeout(1500)
        first = page.evaluate(RESULT)
        for _ in range(20):
            if all(page.evaluate(STORED) or [""]):
                break
            page.wait_for_timeout(500)

        restart()
        check("the next start does not load ash-core", not asked, asked)
        again = page.evaluate(RESULT)
        check("and has the same curves, telemetry and impulse response", again == first, [(k, first[k], again[k]) for k in first if first[k] != again[k]])

        page.evaluate(SET, ["brirTimeWindow", "50ms"]); page.wait_for_timeout(3000)
        check("another time window is analyzed", bool(asked))
        short = page.evaluate(RESULT)
        check("and changes curves and impulse response", short["spectra"] != first["spectra"] and short["taps"] < first["taps"], short)
        page.wait_for_timeout(5000)
        restart()
        check("the start after it has that one, without ash-core", not asked and page.evaluate(RESULT) == short)
        page.evaluate(SET, ["brirTimeWindow", "full"]); page.wait_for_timeout(3000)
        back = page.evaluate(RESULT)
        check("set back, a new analysis gives the first result", bool(asked) and back == first, [(k, first[k], back[k]) for k in first if first[k] != back[k]])

        asked.clear()
        page.evaluate(SET, ["channelMapSelect", page.evaluate("[...channelMapSelect.options].map((o) => o.value).find((v) => v !== channelMapSelect.value)")])
        page.wait_for_timeout(3000)
        check("another channel order too", page.evaluate(RESULT)["spectra"] != first["spectra"])
        page.click("#undoBtn"); page.wait_for_timeout(3000)
        check("undo brings the first result back", page.evaluate(RESULT) == first)
        page.wait_for_timeout(5000)

        # A build with other assets does not trust them.
        page.evaluate("""() => new Promise((ok) => { const open = indexedDB.open('pubicBriqPersistV1'); open.onsuccess = () => {
            const kv = open.result.transaction('kv', 'readwrite').objectStore('kv'), get = kv.get('brirReadyV1');
            get.onsuccess = () => { const r = get.result; r.spectraOf = 'old' + r.spectraOf; r.impulseOf = 'old' + r.impulseOf; r.impulse.channels[0].fill(0);
              kv.put(r, 'brirReadyV1').onsuccess = () => { open.result.close(); ok(); }; }; }; })""")
        restart()
        check("results of another version are not used", bool(asked) and page.evaluate(RESULT) == first)

        page.evaluate("clearAllSlots ? clearAllSlots() : 0") if page.evaluate("typeof clearAllSlots === 'function'") else page.evaluate("[...document.querySelectorAll('button')].find((b) => b.textContent.trim() === 'Clear all').click()")
        page.wait_for_timeout(5500)
        check("without a BRIR nothing stays stored", page.evaluate(STORED) is None and not page.evaluate("state.brirLoaded"), page.evaluate(STORED))
        ctx.close()
finally:
    server.terminate()
    shutil.rmtree(profile, ignore_errors=True)
check("no page errors", not errors, errors)
sys.exit(1 if failed else 0)
