#!/usr/bin/env python3
"""The file player loads a track only to play it: nothing at boot or during live
input, while name, length and position show as if it were loaded.

Usage: python3 tests/file-player.py
"""
import math, os, struct, subprocess, sys, tempfile, time, wave
from playwright.sync_api import sync_playwright

HERE = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
PORT = 8195


def main():
    server = subprocess.Popen([sys.executable, "-m", "http.server", str(PORT), "--bind", "127.0.0.1"],
                              cwd=HERE, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    fails, errors, flac = [], [], []
    tone = os.path.join(tempfile.mkdtemp(), "tone.wav")
    with wave.open(tone, "wb") as w:
        w.setparams((2, 2, 48000, 0, "NONE", ""))
        w.writeframes(b"".join(struct.pack("<hh", *[int(8000 * math.sin(i * 0.05))] * 2) for i in range(48000 * 5)))

    def check(name, ok, seen=""):
        print("ok  " if ok else "FAIL", name, seen)
        if not ok:
            fails.append(name)

    try:
        time.sleep(0.5)
        with sync_playwright() as p:
            browser = p.chromium.launch(channel="chromium", args=[
                "--autoplay-policy=no-user-gesture-required", "--use-fake-device-for-media-stream", "--use-fake-ui-for-media-stream", "--mute-audio"])
            page = browser.new_context(service_workers="block").new_page()
            page.on("pageerror", lambda e: errors.append(str(e)))
            page.on("request", lambda r: flac.append(r.url) if r.url.endswith(".flac") else None)
            page.goto(f"http://127.0.0.1:{PORT}/index.html")
            page.wait_for_function("audioEngine.trackLoaded")
            page.wait_for_timeout(1000)
            js = page.evaluate
            shown = lambda: js("[audioCurrentTime.textContent, audioDuration.textContent]")
            check("nothing loaded at boot, length shown", not flac and not js("audioEl.src") and shown() == ["00:00", "03:08"], shown())
            seek = """(v) => { audioScrubber.dispatchEvent(new Event('pointerdown')); audioScrubber.value = v;
                audioScrubber.dispatchEvent(new Event('input')); audioScrubber.dispatchEvent(new Event('change')); }"""
            js(seek, "500")
            check("seek before the first play", not flac and shown()[0] == "01:34", shown())
            page.click("#audioPlayPauseBtn")
            page.wait_for_function("!audioEl.paused && audioEl.currentTime > 94.3", timeout=15000)
            check("plays from there", len(flac) == 1 and js("audioEl.currentTime") < 100, js("audioEl.currentTime"))
            js(seek, "250")
            page.wait_for_function("audioEl.currentTime > 47 && audioEl.currentTime < 60")
            js("startLiveInput()")
            page.wait_for_function("liveRoutingState.active && audioEl.paused")
            page.wait_for_timeout(500)
            check("live input lets go of it, position kept", not js("audioEl.src") and shown() [1] == "03:08" and shown()[0] >= "00:47", shown())
            js("stopLiveInput()")
            page.click("#audioPlayPauseBtn")
            page.wait_for_function("!audioEl.paused && audioEl.currentTime > 47", timeout=15000)
            check("goes on after live input, without a second download", len(flac) == 1 and js("audioEl.currentTime") < 70)
            page.click("#audioPlayPauseBtn")
            page.click("#audioRestartBtn")
            page.wait_for_function("audioEl.currentTime === 0")
            page.set_input_files("#audioFileInput", tone)
            page.wait_for_function("audioEngine.tracks.length === 2")
            js("selectAudioTrack(1, false)")
            page.wait_for_function("audioDuration.textContent === '00:05'")
            check("length of an added file", js("Math.abs(audioEngine.tracks[1].seconds - 5) < 0.01"))
            js("getDecodedTrackBuffer(1).then((b) => { window.__frames = b.length; })")
            page.wait_for_function("window.__frames > 200000")
            page.wait_for_function("audioEngine.tracks[1].savedId && /\"seconds\":5/.test(localStorage.mybrirTracks)")
            page.reload()
            page.wait_for_function("audioEngine.tracks.length === 2 && audioEngine.activeTrackIdx === 1")
            page.wait_for_timeout(500)
            check("restored after a reload, not loaded", not js("audioEl.src") and shown()[1] == "00:05" and len(flac) == 1, shown())
            page.click("#audioPlayPauseBtn")
            page.wait_for_function("!audioEl.paused && audioEl.currentTime > 0.3", timeout=10000)
            check("restored file plays", True)
            js("getDecodedTrackBuffer(0).then((b) => { window.__frames = b.duration; })")
            page.wait_for_function("Math.abs(window.__frames - 188.04) < 0.1", timeout=20000)
            check("MUSHRA decodes the bundled track", True)
            browser.close()
    finally:
        server.terminate()
    check("no page errors", not errors, errors)
    return 1 if fails else 0


if __name__ == "__main__":
    sys.exit(main())
