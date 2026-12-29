#!/usr/bin/env python3
"""The core's limiter against the browser's DynamicsCompressorNode, which it replaces:
the same signal through both, offline. Quiet, just at the threshold, far above it and
music-like bursts, at 44.1, 48 and 96 kHz. Then in the page: it takes over by itself, and goes when the limiter is
switched off.

Usage: python3 tests/limiter.py   (gate: difference <= -100 dB relative)
"""
import functools, http.server, os, sys, threading
from playwright.sync_api import sync_playwright

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
PORT = 8198
COMPARE = """async ([rate, kind]) => {
  const n = rate * 4;
  const ctx = new OfflineAudioContext({ numberOfChannels: 4, length: n, sampleRate: rate });
  const buffer = ctx.createBuffer(2, n, rate);
  let seed = 1;
  const noise = () => { seed = (Math.imul(seed, 1664525) + 1013904223) >>> 0; return seed / 2147483648 - 1; };
  const [l, r] = [buffer.getChannelData(0), buffer.getChannelData(1)];
  for (let i = 0; i < n; i++) {
    const t = i / rate, s = Math.sin(t * 2 * Math.PI * 220) * 0.7 + noise() * 0.3;
    const g = { quiet: 0.5, edge: 0.97, loud: 4, bursts: (Math.floor(t * 5) % 3 ? 0.4 : 2.5) * (1 - (t * 5) % 1), silence: t < 1 ? 1.5 : 0 }[kind];
    l[i] = s * g; r[i] = (s * 0.6 + noise() * 0.2) * g;
  }
  const source = ctx.createBufferSource(); source.buffer = buffer;
  const theirs = ctx.createDynamicsCompressor();
  for (const [k, v] of Object.entries({ threshold: -0.5, knee: 0, ratio: 20, attack: 0.001, release: 0.06 })) theirs[k].value = v;
  const ours = await briqLimiter(ctx);
  const merge = ctx.createChannelMerger(4);
  [theirs, ours].forEach((node, i) => {
    const split = ctx.createChannelSplitter(2);
    source.connect(node); node.connect(split);
    split.connect(merge, 0, 2 * i); split.connect(merge, 1, 2 * i + 1);
  });
  merge.connect(ctx.destination); source.start();
  const out = await ctx.startRendering();
  let error = 0, power = 0, worst = 0, peak = 0;
  for (let c = 0; c < 2; c++) {
    const a = out.getChannelData(c), b = out.getChannelData(c + 2);
    for (let i = 0; i < n; i++) {
      const d = a[i] - b[i]; error += d * d; power += a[i] * a[i];
      worst = Math.max(worst, Math.abs(d)); peak = Math.max(peak, Math.abs(b[i]));
    }
  }
  return { db: 10 * Math.log10(error / power + 1e-30), worst, peak };
}"""


class Quiet(http.server.SimpleHTTPRequestHandler):
    def log_message(self, *_):
        pass


def main():
    server = http.server.ThreadingHTTPServer(("127.0.0.1", PORT), functools.partial(Quiet, directory=ROOT))
    threading.Thread(target=server.serve_forever, daemon=True).start()
    failed, errors = 0, []

    def check(name, ok, detail=""):
        nonlocal failed
        failed += not ok
        print("PASS" if ok else "FAIL", name, detail, flush=True)

    with sync_playwright() as p:
        browser = p.chromium.launch(args=["--use-fake-device-for-media-stream", "--use-fake-ui-for-media-stream",
                                          "--autoplay-policy=no-user-gesture-required", "--mute-audio"])
        page = browser.new_page()
        page.on("pageerror", lambda e: errors.append(str(e)))
        page.add_init_script("""window.__made = 0;
          const make = BaseAudioContext.prototype.createDynamicsCompressor;
          BaseAudioContext.prototype.createDynamicsCompressor = function () {
            if (this instanceof AudioContext) __made++;
            return make.call(this);
          };""")
        page.goto(f"http://127.0.0.1:{PORT}/index.html")
        page.wait_for_function("!!(window.briqLimiter && window.startLiveInput)")
        for rate in (44100, 48000, 96000):
            for kind in ("quiet", "edge", "loud", "bursts", "silence"):
                r = page.evaluate(COMPARE, [rate, kind])
                check(f"{kind} at {rate}", r["db"] <= -100, f"{r['db']:.1f} dB, worst {r['worst']:.1e}, peak {r['peak']:.2f}")
        name = "() => audioEngine.limiterNode?.constructor.name ?? null"
        page.evaluate("loadFactoryPreset?.()")
        page.evaluate("startLiveInput()")
        page.wait_for_function("liveRoutingState.active && audioEngine.ctx.state === 'running'")
        check("the browser's limiter came first", page.evaluate("__made") >= 1, str(page.evaluate(name)))
        page.wait_for_function("audioEngine.limiterNode instanceof AudioWorkletNode", timeout=8000)
        check("the core's takes over", True)
        page.evaluate("audioLimiterBtn.click()")
        check("off: none is left", page.evaluate(name) is None and not page.evaluate("audioEngine.limiterEnabled"))
        page.evaluate("for (let i = 0; i < 5; i++) audioLimiterBtn.click()")  # ends switched on
        page.wait_for_function("audioEngine.limiterNode instanceof AudioWorkletNode", timeout=8000)
        check("on again after quick switching", page.evaluate("audioEngine.limiterEnabled"))
        browser.close()
    check("no page errors", not errors, str(errors[:2]) if errors else "")
    return 1 if failed else 0


if __name__ == "__main__":
    sys.exit(main())
