#!/usr/bin/env python3
"""Playback-node churn gate: every new BRIR builds a new briq worklet node.

Closed nodes must hand their WASM engine to the next one; otherwise Chrome
runs out of WASM address space after roughly 100 nodes. Nor may they keep
their impulse response (2 MB here) when playback rebuilds its chain: Chrome
does not collect every closed node. The page itself must let go of its nodes:
only those in the graph are left after a collection. Serve the repo root,
then: python3 tests/briq-node-churn.py [url] [count]
"""
import asyncio
import sys

from playwright.async_api import async_playwright

URL = sys.argv[1] if len(sys.argv) > 1 else "http://127.0.0.1:8123/"
COUNT = int(sys.argv[2]) if len(sys.argv) > 2 else 300
MAX_GROWTH_MB = 20
MAX_NODES = 6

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


PLAYBACK = """async (count) => {
  if (!state.brirLoaded) {
    state.brirRawChannels = [0, 1, 2, 3].map((c) => {
      const x = new Float32Array(131072).fill(1e-4);
      x[c] = 0.5;
      return x;
    });
    Object.assign(state, { brirLoaded: true, sampleRate: 48000, brirNumChannels: 4, brirLengthSamples: 131072 });
    state.preset = { name: "churn", pipeline: [{ name: "Volume", enabled: true, channel: null, parameters: { vl: -20 } }] };
    ensureAudioContextInitialized();
    await audioEngine.ctx.resume();
  }
  for (let i = 0; i < count; i++) {
    state.preset.pipeline[0].channel = i % 2 ? null : "L"; // needs a new node
    await rebuildAudioDspChain();
    await new Promise((r) => setTimeout(r, 80)); // the old node closes after its fade
  }
  return audioEngine.engineInfo.kind;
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
        cdp = await page.context.new_cdp_session(page)

        async def held(rebuilds):
            kind = await page.evaluate(PLAYBACK, rebuilds)
            for _ in range(4):
                await cdp.send("HeapProfiler.collectGarbage")
                await page.wait_for_timeout(200)
            return kind, (await cdp.send("Runtime.getHeapUsage"))["backingStorageSize"] / 2**20

        _, before = await held(5)
        kind, after = await held(60)
        proto = (await cdp.send("Runtime.evaluate", {"expression": "AudioWorkletNode.prototype"}))["result"]["objectId"]
        found = (await cdp.send("Runtime.queryObjects", {"prototypeObjectId": proto}))["objects"]["objectId"]
        nodes = (await cdp.send("Runtime.callFunctionOn", {"objectId": found, "returnByValue": True, "functionDeclaration": "function() { return this.length; }"}))["result"]["value"]
        await browser.close()
    print(f"worklet nodes left after {COUNT + 65}: {nodes} (max {MAX_NODES})")
    print(f"built {result['built']}/{COUNT} nodes; error: {result['error']}; pageerrors: {errors[:3]}")
    print(f"ArrayBuffers held after 5 and 65 playback rebuilds: {before:.0f}, {after:.0f} MB (growth max {MAX_GROWTH_MB}); engine: {kind}")
    ok = result["error"] is None and not errors and kind == "worklet" and after - before <= MAX_GROWTH_MB and nodes <= MAX_NODES
    sys.exit(0 if ok else 1)


asyncio.run(main())
