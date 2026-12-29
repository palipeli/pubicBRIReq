#!/usr/bin/env python3
"""Live recorder gate (native/recorder, headless Chromium, needs FFmpeg).
Records a known tone through both capture paths (track processor, worklet) and
checks: level unaffected by the input gain, no dropped samples, every codec
decodes, and no worker or recorder file is loaded outside a recording.
"""
import array, math, os, re, subprocess, sys, tempfile, time
from playwright.sync_api import sync_playwright

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
PORT = 8146
RATE = 44100  # Chromium's fake device
results = []


def check(name, ok, extra=""):
    results.append(bool(ok))
    print(("PASS " if ok else "FAIL ") + name + (f" :: {extra}" if extra else ""))


def decode(path):
    run = subprocess.run(["ffmpeg", "-v", "error", "-i", path, "-af", "pan=mono|c0=c0", "-ar", str(RATE), "-f", "f32le", "-"],
                         capture_output=True, check=True)
    return array.array("f", run.stdout)


def main():
    tmp = tempfile.TemporaryDirectory()
    tone = os.path.join(tmp.name, "tone.wav")
    subprocess.run(["ffmpeg", "-v", "error", "-f", "lavfi", "-i", f"sine=f=1000:r={RATE}:d=60,volume=2", "-ac", "2", tone], check=True)
    server = subprocess.Popen([sys.executable, "-m", "http.server", str(PORT), "--bind", "127.0.0.1"],
                              cwd=ROOT, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    try:
        time.sleep(1)
        with sync_playwright() as p:
            browser = p.chromium.launch(args=["--use-fake-device-for-media-stream", "--use-fake-ui-for-media-stream",
                                              f"--use-file-for-fake-audio-capture={tone}",
                                              "--autoplay-policy=no-user-gesture-required"])
            for path, formats in (("processor", ["wav:32", "flac:24", "mp3:320", "opus:256", "ogg:8"]), ("worklet", ["wav:32", "flac:24"])):
                page = browser.new_context(accept_downloads=True).new_page()
                errors = []
                page.on("pageerror", lambda e: errors.append(str(e)))
                if path == "worklet":
                    page.add_init_script("delete window.MediaStreamTrackProcessor")
                page.goto(f"http://127.0.0.1:{PORT}/index.html")
                page.wait_for_timeout(3000)
                page.evaluate("document.querySelector('.intro-x')?.click()")
                page.click("#uiTabBtn-live")
                workers = lambda: [w for w in page.workers if "recorder" in w.url]
                check(f"{path}: nothing loaded before recording", not workers() and page.evaluate(
                    "!performance.getEntriesByType('resource').some(r => r.name.includes('recorder'))"))
                page.evaluate("liveInputGainSlider.value = -24; liveInputGainSlider.dispatchEvent(new Event('input'))")
                page.click("#liveInputToggleBtn")
                page.wait_for_function("liveRoutingState.active")
                for fmt in formats:
                    page.select_option("#recFormatSelect", fmt)
                    page.click("#recToggleBtn")
                    page.wait_for_timeout(700)
                    if fmt == "flac:24":
                        page.evaluate("restartLiveInput()")
                    page.wait_for_timeout(1500)
                    with page.expect_download() as download:
                        page.click("#recToggleBtn")
                    file = os.path.join(tmp.name, download.value.suggested_filename)
                    download.value.save_as(file)
                    pcm = decode(file)
                    # Chromium fills an audio context's input buffer during the
                    # first ~50 ms, with gaps: worklet path only.
                    mid = pcm[RATE // 2 if path == "worklet" else 3000:-3000]
                    rms = 20 * math.log10(math.sqrt(sum(x * x for x in mid) / len(mid)))
                    check(f"{path} {fmt}: length and raw level", len(pcm) > 1.5 * RATE and abs(rms + 18.06) < 0.3,
                          f"{len(pcm) / RATE:.2f} s, {rms:.2f} dB")
                    if fmt == "wav:32":
                        # A sine obeys x[n+1] + x[n-1] = 2 cos(w) x[n]; a gap breaks it.
                        k = 2 * math.cos(2 * math.pi * 1000 / RATE)
                        worst = max(abs(mid[i + 1] + mid[i - 1] - k * mid[i]) for i in range(1, len(mid) - 1))
                        check(f"{path} {fmt}: no dropped samples", worst < 1e-3, f"{worst:.1e}")
                    page.wait_for_timeout(300)
                    check(f"{path} {fmt}: worker gone", not workers())
                dot = lambda: page.evaluate("document.getElementById('uiTabBtn-live').dataset.signal || ''")
                blinks = lambda: page.evaluate("""async () => {
                    const dot = document.querySelector('#uiTabBtn-live .live-dot'), seen = new Set();
                    for (let i = 0; i < 30; i++) { seen.add(dot.style.opacity); await new Promise(r => setTimeout(r, 40)); }
                    return seen.has('0') && [...seen].some((v) => v > 0.99);
                }""")
                check(f"{path}: dot blinks for processing", dot() == "processing" and blinks(), dot())
                page.click("#recToggleBtn")
                page.wait_for_timeout(700)
                check(f"{path}: dot blinks for recording while processing", dot() == "recording" and blinks(), dot())
                page.click("#liveInputToggleBtn")
                page.wait_for_timeout(300)
                check(f"{path}: dot blinks for recording alone", dot() == "recording" and blinks(), dot())
                with page.expect_download():
                    page.click("#recToggleBtn")
                page.wait_for_timeout(300)
                check(f"{path}: dot idle afterwards", dot() == "" and not blinks(), dot())
                check(f"{path}: no page errors", not errors, "; ".join(errors))
                page.context.close()
            browser.close()
    finally:
        server.terminate()
        tmp.cleanup()
    sys.exit(0 if all(results) else 1)


if __name__ == "__main__":
    main()
