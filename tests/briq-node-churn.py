#!/usr/bin/env python3
"""Playback-node churn gate: every new BRIR builds a new briq worklet node.

Closed nodes must hand their WASM engine to the next one; otherwise Chrome
runs out of WASM address space after roughly 100 nodes. Serve the repo root,
then: python3 tests/briq-node-churn.py [url] [count]
"""
import asyncio
import sys

from playwright.async_api import async_playwright

URL = sys.argv[1] if len(sys.argv) > 1 else "http://127.0.0.1:8123/"
COUNT = int(sys.argv[2]) if len(sys.argv) > 2 else 300

CHURN = """async (count) => {
  const ctx = new AudioContext({ sampleRate: 48000 });
  await ctx.resume();
  const frames = 65536;
  const channels = [0, 1, 2, 3].map((c) => {
    const x = new Float32Array(frames);
    x[c] = 0.5;
    return x;
  });
  const source = { channels, srcFs: 48000, presetObj: null, cacheId: "churn" };
  for (let i = 0; i < count; i++) {
    try {
      const branch = await tryBuildWorkletBranch(ctx, null, source);
      branch.output.connect(ctx.destination);
      branch.dispose();
    } catch (err) {
      return { built: i, error: String(err && err.message || err) };
    }
  }
  return { built: count, error: null };
}"""


async def main():
    async with async_playwright() as p:
        browser = await p.chromium.launch(args=["--autoplay-policy=no-user-gesture-required"])
        page = await browser.new_page()
        errors = []
        page.on("pageerror", lambda e: errors.append(str(e)))

        async def route(r):
            if r.request.url.startswith(URL):
                await r.continue_()
            else:
                await r.abort()

        await page.route("**/*", route)
        await page.goto(URL)
        await page.wait_for_function("typeof tryBuildWorkletBranch === 'function'")
        await page.wait_for_timeout(4000)
        result = await page.evaluate(CHURN, COUNT)
        await browser.close()
    print(f"built {result['built']}/{COUNT} nodes; error: {result['error']}; pageerrors: {errors[:3]}")
    sys.exit(0 if result["error"] is None and not errors else 1)


asyncio.run(main())
