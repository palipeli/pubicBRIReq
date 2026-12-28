#!/usr/bin/env python3
"""Recording of the Spatial player (headless Chromium, needs FFmpeg and numpy).

    python3 tests/spatial-record.py TRACK

Compares the file with the sound the player hands to the EQ chain, sample by
sample, and checks that volume and EQ are not in it, that pauses are left out,
that cuts do not click, and that nothing extra runs outside a recording.
"""
import os, subprocess, sys, tempfile, time
import numpy as np
from playwright.sync_api import sync_playwright

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
PORT = 8149
RATE = 48000
results = []

TAP = """async () => {
  const ctx = audioEngine.ctx;
  await ctx.audioWorklet.addModule('js/worklet.js?tap');
  const node = new AudioWorkletNode(ctx, 'recorder-capture', { numberOfOutputs: 0 }), ch = new MessageChannel();
  window.__tap = [];
  ch.port1.onmessage = (e) => e.data && __tap.push(e.data);
  node.port.postMessage(ch.port2, [ch.port2]);
  audioEngine.binauralBus.connect(node);
}"""


def check(name, ok, extra=""):
    results.append(bool(ok))
    print(("PASS " if ok else "FAIL ") + name + (f" :: {extra}" if extra != "" else ""), flush=True)


def decode(path):
    raw = subprocess.run(["ffmpeg", "-v", "error", "-i", path, "-f", "f32le", "-"], capture_output=True, check=True).stdout
    return np.frombuffer(raw, np.float32).reshape(-1, 2)


def find(part, whole):
    """Offset of `part` in `whole`, by its most telling samples."""
    k = int(np.argmax(np.abs(part[:4000, 0])))
    for at in np.flatnonzero(whole[:, 0] == part[k, 0]):
        i = at - k
        if i >= 0 and i + len(part) <= len(whole) and np.array_equal(part[:64], whole[i:i + 64]):
            return i
    return None


def main():
    track = os.path.abspath(sys.argv[1])
    tmp = tempfile.TemporaryDirectory()
    server = subprocess.Popen([sys.executable, "-m", "http.server", str(PORT), "--bind", "127.0.0.1"],
                              cwd=ROOT, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    try:
        time.sleep(1)
        with sync_playwright() as p:
            browser = p.chromium.launch(args=["--autoplay-policy=no-user-gesture-required", "--mute-audio"])
            page = browser.new_context(accept_downloads=True).new_page()
            errors = []
            page.on("pageerror", lambda e: errors.append(str(e)))
            page.goto(f"http://127.0.0.1:{PORT}/index.html")
            page.wait_for_timeout(3000)
            def workers(name):
                # Worker scripts share one URL; the name is in the worker.
                want = name.removesuffix("-worker")
                out = []
                for w in page.workers:
                    try:
                        if w.evaluate("self.name") == want:
                            out.append(w)
                    except Exception:
                        pass
                return out
            play = lambda: page.evaluate("spatialPlayPauseBtn.click()")
            volume = lambda db: page.evaluate("(v) => { spatialVolumeRange.value = v; spatialVolumeRange.dispatchEvent(new Event('input')); }", db)

            def source(kind, fmt="wav:32"):
                page.click("#uiTabBtn-live")
                page.select_option("#recSourceSelect", kind)
                page.select_option("#recFormatSelect", fmt)

            def record():
                page.evaluate("recToggleBtn.click()")
                page.wait_for_function("recToggleBtn.textContent === 'Stop recording' && !recToggleBtn.disabled")

            def finish():
                with page.expect_download() as download:
                    page.evaluate("recToggleBtn.click()")
                file = os.path.join(tmp.name, f"{len(results)}-" + download.value.suggested_filename)
                download.value.save_as(file)
                page.wait_for_function("recToggleBtn.textContent === 'Record' && !recToggleBtn.disabled")
                return decode(file)

            page.click("#uiTabBtn-spatial")
            page.wait_for_timeout(300)
            page.set_input_files("#spatialFileInput", track)
            page.wait_for_function("spatialNowChips.children.length >= 4")
            source("spatial")

            record()
            check("ready before playback, without waking the player", "Ready" in page.text_content("#recStatus")
                  and not workers("spatial-worker"), page.text_content("#recStatus"))
            page.evaluate("recToggleBtn.click()")
            page.wait_for_function("recToggleBtn.textContent === 'Record' && !recToggleBtn.disabled")
            check("stopped before playback: nothing recorded", page.text_content("#recStatus") == "Nothing recorded")

            # Same samples as the player gives the chain.
            volume(0)
            page.evaluate("loadFactoryPreset()")
            page.evaluate(TAP)
            record()
            page.evaluate("spatialSeekRange.dispatchEvent(new Event('change'))")
            play()
            page.wait_for_function("window.__spatialPlaying")
            page.wait_for_timeout(5000)
            check("time counts", " kHz" in page.text_content("#recStatus"), page.text_content("#recStatus"))
            got = finish()
            page.wait_for_timeout(300)
            check("recorder gone, player keeps playing", not workers("recorder") and page.evaluate("!!window.__spatialPlaying"))
            planes = page.evaluate("""() => { const n = __tap.reduce((s, b) => s + b[0].length, 0), out = new Float32Array(2 * n); let i = 0;
                for (const [l, r = l] of __tap) for (let k = 0; k < l.length; k++) { out[i++] = l[k]; out[i++] = r[k]; }
                let s = ''; const b = new Uint8Array(out.buffer); for (let k = 0; k < b.length; k += 32768) s += String.fromCharCode(...b.subarray(k, k + 32768)); return btoa(s); }""")
            import base64
            heard = np.frombuffer(base64.b64decode(planes), np.float32).reshape(-1, 2)
            mid = got[600:-600]
            at = find(mid, heard)
            check("bit-identical to the player's sound before the EQ", at is not None and np.array_equal(mid, heard[at:at + len(mid)]),
                  f"{len(got) / RATE:.2f} s, peak {np.abs(got).max():.3f}, offset {at}")

            # From the same place with volume down and another preset.
            page.evaluate("spatialStopBtn.click()")
            page.wait_for_timeout(500)
            volume(-30)
            page.select_option("#recFormatSelect", "flac:24")
            page.evaluate("state.preset.pipeline.forEach(s => { s.enabled = false; }); rebuildAudioDspChain()")
            record()
            play()
            page.wait_for_function("window.__spatialPlaying")
            page.wait_for_timeout(3000)
            page.evaluate("spatialPlayPauseBtn.click()")
            page.wait_for_timeout(1500)
            play()
            page.wait_for_timeout(1500)
            other = finish()
            n = min(len(got), len(other)) - 1200
            # The encoder rounds halves away from zero.
            scaled = got[:n].astype(np.float64) * 2**23
            exact = np.trunc(scaled + np.copysign(0.5, scaled)) / 2**23
            wrong = np.abs(exact - other[:n]) * 2**23
            check("volume, preset and a pause change nothing; FLAC is lossless", n > 3 * RATE and np.array_equal(exact.astype(np.float32), other[:n]), f"{n / RATE:.2f} s compared, {np.count_nonzero(wrong)} samples differ, by up to {wrong.max():.1f} steps")

            source("spatial")
            # Stop keeps the recording open; the next start goes on in the file.
            record()
            page.wait_for_timeout(1200)
            page.evaluate("spatialSeekRange.value = 100; spatialSeekRange.dispatchEvent(new Event('change'))")
            page.wait_for_timeout(1200)
            page.evaluate("spatialStopBtn.click()")
            page.wait_for_timeout(800)
            check("stopping playback leaves the recording open", workers("spatial-worker") and page.text_content("#recToggleBtn") == "Stop recording")
            page.evaluate("spatialSeekRange.value = 60; spatialSeekRange.dispatchEvent(new Event('change'))")
            play()
            page.wait_for_timeout(1500)
            page.evaluate("spatialStopBtn.click()")
            page.wait_for_timeout(300)
            cut = finish()
            page.wait_for_timeout(300)
            # Both sides of a cut fade to exactly zero (the fade is 576 samples).
            zero = np.flatnonzero((cut == 0).all(axis=1))
            runs = [r for r in np.split(zero, np.flatnonzero(np.diff(zero) > 1) + 1) if len(r) > 1 and 2000 < r[0] < len(cut) - 2000]
            joins = [int(z) for r in runs for z in (r[0], r[-1])]
            step = max((float(np.abs(np.diff(cut[z - 8:z + 10], axis=0)).max()) for z in joins), default=1)
            loudest = float(np.abs(np.diff(cut, axis=0)).max())
            far = min((abs(int(np.abs(np.diff(cut, axis=0)).max(axis=1).argmax()) - z) for z in joins), default=0)
            check("seek and stop within one file, without clicks", len(cut) > 2.5 * RATE and len(runs) == 2 and step < 0.02 and far > 576,
                  f"{len(cut) / RATE:.2f} s, joins {joins}, step there {step:.4f}; largest step {loudest:.3f}, {far} samples away")
            check("afterwards nothing is left running", not workers("spatial-worker") and not workers("recorder"), [w.url for w in page.workers])

            source("spatial", "flac:24")
            play()
            page.wait_for_function("window.__spatialPlaying")
            page.wait_for_timeout(500)
            record()
            page.wait_for_timeout(1500)
            flac = finish()
            check("FLAC, started while playing", len(flac) > RATE and np.abs(flac).max() > 0.01, f"{len(flac) / RATE:.2f} s")

            page.reload()
            page.wait_for_timeout(2500)
            check("source is remembered", page.input_value("#recSourceSelect") == "spatial")
            check("no page errors", not errors, errors[:3])
            browser.close()
    finally:
        server.terminate()
        tmp.cleanup()
    print(f"{sum(results)}/{len(results)} passed")
    sys.exit(0 if all(results) else 1)


main()
