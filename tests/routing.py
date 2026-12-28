#!/usr/bin/env python3
"""Who keeps the BRIR. Live input, files, briq-surround and the spatial player in
the real app, with a BRIR that turns sound into silence but for a marked delay:
what passes through it can be told apart. Usage: python3 tests/routing.py [TRACK]
(an E-AC-3 JOC file; without one the player itself is left out)."""
import os, subprocess, sys, time
from playwright.sync_api import sync_playwright

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
PORT = 8161
SETUP = """async () => {
  loadFactoryPreset();
  const fs = 48000, n = 4096, wav = new DataView(new ArrayBuffer(44 + n * 4 * 4));
  const text = (at, s) => [...s].forEach((c, i) => wav.setUint8(at + i, c.charCodeAt(0)));
  text(0, 'RIFF'); wav.setUint32(4, 36 + n * 16, true); text(8, 'WAVEfmt '); wav.setUint32(16, 16, true);
  wav.setUint16(20, 3, true); wav.setUint16(22, 4, true); wav.setUint32(24, fs, true); wav.setUint32(28, fs * 16, true);
  wav.setUint16(32, 16, true); wav.setUint16(34, 32, true); text(36, 'data'); wav.setUint32(40, n * 16, true);
  for (const c of [0, 3]) wav.setFloat32(44 + (40 * 4 + c) * 4, 0.9, true);
  await handleBrirFiles([new File([wav.buffer], 'BRIR_test.wav', { type: 'audio/wav' })]);
  ensureAudioContextInitialized();
  await audioEngine.ctx.resume();
  await new Promise((r) => setTimeout(r, 900));
  const hrir = new Float32Array(16 * 256);
  for (let p = 0; p < 16; p++) hrir[p * 256 + 10] = 0.4;
  __upmix71.setTestHrirs(hrir);
  // Level of a sine fed into one bus, and whether each chain holds a BRIR.
  window.probe = async (bus) => {
    const ctx = audioEngine.ctx, osc = ctx.createOscillator(), tap = ctx.createAnalyser(), out = {};
    osc.frequency.value = 440; osc.connect(audioEngine[bus]); osc.start();
    const level = async (node) => {
      node.connect(tap); await new Promise((r) => setTimeout(r, 260));
      const b = new Float32Array(tap.fftSize); tap.getFloatTimeDomainData(b); node.disconnect(tap);
      return Math.sqrt(b.reduce((s, v) => s + v * v, 0) / b.length);
    };
    await new Promise((r) => setTimeout(r, 200));
    out.main = await level(audioEngine.activeBranch.output);
    out.binaural = audioEngine.binauralBranch ? await level(audioEngine.binauralBranch.output) : 0;
    osc.stop(); osc.disconnect();
    out.mainIr = audioEngine.activeBranch.irInfo?.frames || 0;
    out.binauralIr = audioEngine.binauralBranch ? audioEngine.binauralBranch.irInfo?.frames || 0 : null;
    return out;
  };
}"""


def main():
    track = sys.argv[1] if len(sys.argv) > 1 else None
    server = subprocess.Popen([sys.executable, "-m", "http.server", str(PORT), "--bind", "127.0.0.1"],
                              cwd=ROOT, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    time.sleep(0.8)
    results, errors = [], []

    def check(name, ok, detail=""):
        results.append(ok)
        print("PASS" if ok else "FAIL", name, detail)

    try:
        with sync_playwright() as p:
            b = p.chromium.launch(args=["--autoplay-policy=no-user-gesture-required"])
            page = b.new_page(viewport={"width": 1440, "height": 900})
            page.on("pageerror", lambda e: errors.append(str(e)))
            page.route("**/*", lambda r: r.continue_() if "127.0.0.1" in r.request.url else r.abort())
            page.goto(f"http://127.0.0.1:{PORT}/")
            page.wait_for_function("typeof syncSpatialPanel === 'function' && typeof loadFactoryPreset === 'function'")
            page.wait_for_timeout(1200)
            page.evaluate(SETUP)
            probe = lambda bus: page.evaluate("(b) => probe(b)", bus)
            brir = lambda r: r["main"] > 0.01 and r["mainIr"] > 0 and r["binaural"] < 1e-4
            other = lambda r: r["main"] < 1e-4 and r["binaural"] > 0.01 and r["binauralIr"] == 0

            f, l = probe("fileInputBus"), probe("liveInputBus")
            check("normal: files and live input use the BRIR", brir(f) and brir(l), (f, l))
            check("normal: no second chain", f["binauralIr"] is None)

            node = page.evaluate("() => { window.mainNode = audioEngine.activeBranch; }")
            page.click("#upmix71EnableBtn", force=True) if page.is_visible("#upmix71EnableBtn") else page.evaluate("upmix71EnableBtn.click()")
            page.wait_for_function("isUpmix71Wired() && !!audioEngine.binauralBranch", timeout=15000)
            f, l = probe("fileInputBus"), probe("liveInputBus")
            check("surround: files go through it, not through the BRIR", other(f), f)
            check("surround: live input keeps the BRIR", brir(l), l)
            check("surround: the live chain was not rebuilt", page.evaluate("mainNode === audioEngine.activeBranch"))
            before = probe("fileInputBus")["binaural"]
            page.evaluate("""() => { const s = state.preset.pipeline.find((x) => x.name === 'Volume' && x.enabled);
                window.vol = s; s.parameters.vl = (s.parameters.vl || 0) - 12; scheduleAudioDspUpdate(); }""")
            page.wait_for_timeout(700)
            after = probe("fileInputBus")["binaural"]
            check("surround: the chain's effects come after it, once", 0.2 < after / before < 0.32, round(after / before, 3))
            page.evaluate("() => { vol.parameters.vl += 12; scheduleAudioDspUpdate(); }")
            page.evaluate("upmix71LiveToggleBtn.click()")
            page.wait_for_timeout(900)
            l = probe("liveInputBus")
            check("surround on live input when asked", other(l), l)
            page.evaluate("upmix71EnableBtn.click()")
            page.wait_for_timeout(900)
            f, l = probe("fileInputBus"), probe("liveInputBus")
            check("live only: files are back on the BRIR", brir(f) and other(l), (f, l))
            page.evaluate("upmix71LiveToggleBtn.click()")
            page.wait_for_timeout(900)
            check("off: everything back, second chain gone", brir(probe("liveInputBus")) and page.evaluate("!audioEngine.binauralBranch && !state.upmix71.enabled"))

            if track:
                page.evaluate("""async () => { await persistIdbPut('kv', 'spatialBrirV2', { key: 't', fs: 48000, taps: 256, data: (() => { const f = new Float32Array(24 * 256); for (let i = 0; i < 24; i++) f[i * 256 + 8] = 0.5; return f.buffer; })() });
                    state.spatial = { brirSetMeta: { key: 't', fs: 48000, taps: 256, layout: '7.1.4', spaceId: ashSpaceSelect.value, listenerName: 't' } }; syncSpatialPanel(); }""")
                page.click("#uiTabBtn-spatial")
                page.set_input_files("#spatialFileInput", track)
                page.wait_for_function("spatialNowChips.children.length > 2", timeout=20000)
                page.evaluate("() => { window.mainNode = audioEngine.activeBranch; spatialPlayPauseBtn.click(); }")
                page.wait_for_function("window.__spatialPlaying && !!audioEngine.binauralBranch", timeout=20000)
                page.wait_for_timeout(2500)
                l = probe("liveInputBus")
                check("player: its sound goes past the BRIR", l["binaural"] > 0.001 and l["binauralIr"] == 0, l)
                check("player: live input keeps the BRIR", l["main"] > 0.01 and l["mainIr"] > 0)
                check("player: the live chain was not rebuilt", page.evaluate("mainNode === audioEngine.activeBranch"))
                page.evaluate("spatialStopBtn.click()")
                page.wait_for_timeout(1000)
                check("player stopped: second chain gone", page.evaluate("!audioEngine.binauralBranch"))
            check("no page errors", not errors, errors[:3])
            b.close()
    finally:
        server.terminate()
    print(f"{sum(results)}/{len(results)} passed")
    return 0 if all(results) else 1


if __name__ == "__main__":
    sys.exit(main())
