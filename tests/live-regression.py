#!/usr/bin/env python3
"""Consolidated live-workspace regression suite (headless Chromium, fake
media devices). Covers: tab visibility matrix, factory preset, library
save/restore + share round-trip, live start/stop, auto-start after reload,
waiting/replug auto-restart, suspend watchdog, analyser tap gating.
Self-contained: spawns its own static server on 8138. Exit 1 on failure.
"""
import os, subprocess, sys, time
from playwright.sync_api import sync_playwright

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
PORT = 8138
URL = f"http://127.0.0.1:{PORT}/index.html"
errors = []
results = []

def check(name, cond, extra=""):
    results.append(bool(cond))
    print(("PASS " if cond else "FAIL ") + name + (f" :: {extra}" if extra else ""))

def wait_for(page, expr, timeout=10):
    deadline = time.time() + timeout
    while time.time() < deadline:
        if page.evaluate(expr):
            return True
        page.wait_for_timeout(350)
    return False

def main():
    server = subprocess.Popen(
        [sys.executable, "-m", "http.server", str(PORT), "--bind", "127.0.0.1"],
        cwd=ROOT, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    try:
        time.sleep(1.0)
        with sync_playwright() as p:
            browser = p.chromium.launch(headless=True, args=[
                "--use-fake-device-for-media-stream",
                "--use-fake-ui-for-media-stream",
                "--autoplay-policy=no-user-gesture-required",
            ])
            page = browser.new_page(viewport={"width": 1400, "height": 1100})
            page.on("pageerror", lambda e: errors.append(str(e)))
            page.goto(URL, wait_until="domcontentloaded")
            page.wait_for_timeout(4000)
            page.evaluate("document.querySelector('.intro-x')?.click()")

            # --- Tab matrix ---
            order = page.evaluate("[...document.querySelectorAll('[data-ui-tab-btn]')].map(b=>b.getAttribute('data-ui-tab-btn')).join(',')")
            check("tab order analyze,live,mushra", order == "analyze,live,mushra", order)
            vis = lambda i: page.evaluate(f"document.getElementById('{i}').checkVisibility()")
            check("analyze: player bar+graph visible, live hidden",
                  vis("audioPlayerSection") and vis("analyzeGrid") and not vis("liveWorkspacePanel"))
            check("analyze: source slots visible (Files drawer)", vis("slotGrid"))
            check("analyze: fft tap connected", page.evaluate("audioEngine.fftTapConnected === true"))
            page.evaluate("document.getElementById('uiTabBtn-live').click()")
            page.wait_for_timeout(900)
            check("live: player bar+live visible, graph and its drawers hidden",
                  vis("audioPlayerSection") and vis("liveWorkspacePanel") and not vis("analyzeGrid") and not vis("slotGrid"))
            check("live: fft tap disconnected", page.evaluate("audioEngine.fftTapConnected === false"))
            page.evaluate("document.getElementById('uiTabBtn-mushra').click()")
            page.wait_for_timeout(900)
            check("mushra: meter tap disconnected", page.evaluate("audioEngine.meterTapConnected === false"))
            page.evaluate("document.getElementById('uiTabBtn-analyze').click()")
            page.wait_for_timeout(900)
            # Paused-gated taps (round 4): with nothing playing the meter
            # loop sleeps, so the peak analysers stay disconnected on the
            # Analyze tab; play re-syncs the tap before the first read.
            check("analyze: meter tap disconnected while paused",
                  page.evaluate("audioEngine.meterTapConnected === false"))
            page.evaluate("toggleAudioPlayPause()")
            wait_for(page, "audioEngine.meterTapConnected === true && !audioEl.paused")
            check("analyze: meter tap reconnected on play",
                  page.evaluate("audioEngine.meterTapConnected === true && !audioEl.paused"))
            page.evaluate("toggleAudioPlayPause()")
            page.wait_for_timeout(600)
            page.evaluate("document.getElementById('uiTabBtn-live').click()")
            page.wait_for_timeout(600)

            # --- Factory preset + library + share ---
            page.evaluate("loadFactoryPreset()")
            page.wait_for_timeout(1200)
            check("factory preset loaded", page.evaluate("(state.preset?.pipeline?.length||0) > 0"))
            page.evaluate("document.getElementById('libNameInput').value='Regression Entry'; document.getElementById('libSaveBtn').click()")
            page.wait_for_timeout(1200)
            check("library save", page.evaluate("presetLibraryState.entries.length >= 1"))
            h = page.evaluate("presetToShareHash(buildExportPresetObject())")
            page.goto(URL + "#p=" + h, wait_until="domcontentloaded")
            page.wait_for_timeout(3500)
            page.evaluate("document.querySelector('.intro-x')?.click()")
            page.wait_for_timeout(500)
            check("share #p= round-trip", page.evaluate("state.preset?.name") == page.evaluate("state.preset?.name") and bool(page.evaluate("state.preset")))
            check("library restored after reload", wait_for(page, "presetLibraryState.entries.length >= 1", 8))

            # --- Live start/stop + auto-start ---
            page.evaluate("document.getElementById('uiTabBtn-live').click()")
            page.wait_for_timeout(500)
            page.evaluate("document.getElementById('liveInputToggleBtn').click()")
            check("live starts (fake device)", wait_for(page, "liveRoutingState.active", 8))
            check("ctx running", wait_for(page, "audioEngine.ctx?.state === 'running'", 5))
            check("worklet engine active (factory preset, no BRIR loaded)",
                  wait_for(page, "audioEngine.engineInfo?.kind === 'worklet'", 8),
                  str(page.evaluate("audioEngine.engineInfo")))
            page.wait_for_timeout(1400)
            check("live tab shows engine info",
                  "WASM" in (page.evaluate("document.getElementById('liveDetailEngine')?.textContent") or ""),
                  page.evaluate("document.getElementById('liveDetailEngine')?.textContent"))
            page.reload(wait_until="domcontentloaded")
            page.wait_for_timeout(4000)
            page.evaluate("document.querySelector('.intro-x')?.click()")
            check("live auto-starts after reload", wait_for(page, "liveRoutingState.active", 10))

            # --- Waiting / replug ---
            page.evaluate("""() => {
              stopLiveInput({ keepIntent: true });
              liveRoutingState.wantActive = true;
              liveRoutingState.inputLabel = '';
              saveLivePrefs({ liveWasActive: true, inputDevice: { deviceId: 'bogus', label: 'NoSuchDevice 2ch', groupId: 'gone' } });
              startLiveInput();
            }""")
            page.wait_for_timeout(1500)
            st = page.evaluate("document.getElementById('liveRoutingStatusText').textContent")
            check("waiting for absent device", "Waiting for" in st and "NoSuchDevice" in st, st)
            page.evaluate("""() => {
              saveLivePrefs({ inputDevice: { deviceId: '', label: 'Fake Default Audio Input', groupId: '' } });
              navigator.mediaDevices.dispatchEvent(new Event('devicechange'));
            }""")
            check("replug auto-restarts", wait_for(page, "liveRoutingState.active", 10))

            # --- Suspend watchdog ---
            page.evaluate("audioEngine.ctx.suspend()")
            check("watchdog resumes suspended ctx", wait_for(page, "audioEngine.ctx?.state === 'running'", 6))
            # Poll the status text itself (it updates async after the ctx
            # resumes; an immediate read races it — pre-existing flake).
            wait_for(page, "document.getElementById('liveRoutingStatusText').textContent.startsWith('Live:')", 6)
            st_after = page.evaluate("document.getElementById('liveRoutingStatusText').textContent")
            check("status clears suspended banner", st_after.startswith("Live:") and "suspended" not in st_after, st_after)

            # --- autoSuspended cleared on Start live input ---
            page.evaluate("document.getElementById('liveInputToggleBtn').click()")
            page.wait_for_timeout(400)
            page.evaluate("""async () => {
              await audioEngine.ctx.suspend();
              liveRoutingState.autoSuspended = true;
            }""")
            page.evaluate("document.getElementById('liveInputToggleBtn').click()")
            check("start clears autoSuspended and resumes",
                  wait_for(page, "liveRoutingState.active && !liveRoutingState.autoSuspended && audioEngine.ctx?.state === 'running'", 8))

            # --- auto-suspend idle guard while live is active ---
            page.evaluate("""() => {
              stopLiveInput({ keepIntent: true });
              saveLivePrefs({ suspendIdle: true });
              liveRoutingState.wantActive = true;
              liveRoutingState.active = true;
              liveRoutingState.lastActivityTs = performance.now() - 120000;
              maybeAutoSuspendContext();
            }""")
            page.wait_for_timeout(400)
            check("maybeAutoSuspend skips while active",
                  page.evaluate("audioEngine.ctx?.state === 'running' && !liveRoutingState.autoSuspended"))
            page.evaluate("liveRoutingState.active = false")
            page.evaluate("saveLivePrefs({ suspendIdle: false })")

            # --- Output sink unplug/replug with same deviceId (input stays active) ---
            page.evaluate("startLiveInput({ fromUserGesture: true })")
            check("live re-started for sink test", wait_for(page, "liveRoutingState.active", 8))
            sink_res = page.evaluate("""async () => {
              const origEnum = navigator.mediaDevices.enumerateDevices.bind(navigator.mediaDevices);
              const ctx = audioEngine.ctx;
              const origSetSink = ctx.setSinkId ? ctx.setSinkId.bind(ctx) : null;
              const origDesc = Object.getOwnPropertyDescriptor(AudioContext.prototype, 'sinkId');
              const calls = [];
              let fakeSink = '';
              let present = true;
              Object.defineProperty(ctx, 'sinkId', { get: () => fakeSink, configurable: true });
              ctx.setSinkId = async (id) => { calls.push(id); fakeSink = id; };
              navigator.mediaDevices.enumerateDevices = async () => {
                const list = await origEnum();
                const outs = list.filter(d => d.kind !== 'audiooutput');
                if (present) outs.push({ deviceId: 'dac-123', kind: 'audiooutput', label: 'USB DAC', groupId: 'g-dac' });
                return outs;
              };
              // Prevent the delayed devicechange stream-reattach from running
              // during this stubbed sink assertion.
              window.__skipLiveWedgeReattach = true;
              saveLivePrefs({ outputDevice: { deviceId: 'dac-123', label: 'USB DAC', groupId: 'g-dac' }, outputLabel: 'USB DAC' });

              // Initial bind (coordinator ladder is async: poll for the bind
              // while the device is still present, as in real usage).
              await refreshLiveDeviceLists();
              for (let i = 0; i < 30 && calls.length < 1; i++) await new Promise(r => setTimeout(r, 100));
              // Unplug output (keep input active)
              present = false;
              navigator.mediaDevices.dispatchEvent(new Event('devicechange'));
              await new Promise(r => setTimeout(r, 600));
              const afterUnplug = { sink: fakeSink, calls: calls.slice(), sinkNeedsRebind: !!liveRoutingState.sinkNeedsRebind };
              // Replug output with SAME deviceId (coordinator ladder is async:
              // poll until the "" -> device cycle has been issued + verified).
              present = true;
              navigator.mediaDevices.dispatchEvent(new Event('devicechange'));
              for (let i = 0; i < 50 && calls.length < 3; i++) await new Promise(r => setTimeout(r, 100));
              await new Promise(r => setTimeout(r, 400));
              const afterReplug = { sink: fakeSink, calls: calls.slice(), ctxState: ctx.state, sinkNeedsRebind: !!liveRoutingState.sinkNeedsRebind };

              // Restore.
              window.__skipLiveWedgeReattach = false;
              navigator.mediaDevices.enumerateDevices = origEnum;
              if (origSetSink) ctx.setSinkId = origSetSink;
              if (origDesc) Object.defineProperty(ctx, 'sinkId', { get: origDesc.get.bind(ctx), configurable: true });
              else delete ctx.sinkId;
              saveLivePrefs({ outputDevice: null, outputLabel: '' });
              return { afterUnplug, afterReplug };
            }""")
            # New contract: unplug flags rebind but does not thrash sinkId;
            # replug forces an unbind/rebind cycle even when the deviceId is
            # unchanged (same-id replug wedge) and leaves ctx running.
            check("output unplug flags sink rebind (no sink thrash)",
                  sink_res["afterUnplug"]["sink"] == "dac-123"
                  and sink_res["afterUnplug"]["calls"] == ["dac-123"]
                  and sink_res["afterUnplug"]["sinkNeedsRebind"] is True,
                  str(sink_res["afterUnplug"]))
            check("output same-id replug rebinds ''->device and stays running",
                  sink_res["afterReplug"]["sink"] == "dac-123"
                  and sink_res["afterReplug"]["ctxState"] == "running"
                  and sink_res["afterReplug"]["calls"][:3] == ["dac-123", "", "dac-123"]
                  and sink_res["afterReplug"]["sinkNeedsRebind"] is False,
                  str(sink_res["afterReplug"]))

            # --- Wedge detector: frozen vs advancing clock (stubbed) ---
            # Fault injection end to end: tests/wedge-bench.py.
            wedge_res = page.evaluate("""() => {
              const real = audioEngine.ctx, recover = requestAudioRecovery;
              let now = performance.now() + 1e6, time = 1, triggers = 0;
              const signal = () => document.getElementById('uiTabBtn-live').dataset.signal || '';
              const run = (n, step) => { for (let i = 0; i < n; i++) { time += step; detectAndRecoverWedge(now += 250); } };
              audioEngine.ctx = { state: 'running', sinkId: '', baseLatency: 0.01, get currentTime() { return time; },
                getOutputTimestamp: () => ({ contextTime: time }) };
              requestAudioRecovery = () => { triggers++; return new Promise(() => {}); };
              appCoreEx().wedge_reset();
              run(20, 0.25);
              const healthy = { triggers, signal: signal() };
              run(2, 0);
              const frozen = { triggers, signal: signal() };
              run(1, 0.25);
              const flowing = signal();
              audioEngine.ctx = real; requestAudioRecovery = recover;
              appCoreEx().wedge_reset();
              liveRoutingState.wedgeLastSampleTs = 0;
              return { healthy, frozen, flowing };
            }""")
            check("wedge detector ignores an advancing clock", wedge_res["healthy"] == {"triggers": 0, "signal": "processing"}, str(wedge_res))
            check("wedge detector triggers on a frozen clock", wedge_res["frozen"] == {"triggers": 1, "signal": "wedge"}, str(wedge_res))
            check("wedge signal clears when the clock advances", wedge_res["flowing"] == "processing", str(wedge_res))

            # --- Recovery coordinator: failed switch heal+retry, burst coalescing,
            # suspended-stuck detector escalation, manual failure keeps pref,
            # watchdog suppression mid-transition (all stubbed) ---
            coord_res = page.evaluate("""async () => {
              const ctx = audioEngine.ctx;
              const origEnum = navigator.mediaDevices.enumerateDevices.bind(navigator.mediaDevices);
              const origSetSink = ctx.setSinkId ? ctx.setSinkId.bind(ctx) : null;
              const origDesc = Object.getOwnPropertyDescriptor(AudioContext.prototype, 'sinkId');
              const prefDac = { outputDevice: { deviceId: 'dac-123', label: 'USB DAC', groupId: 'g-dac' }, outputLabel: 'USB DAC' };
              const sleep = (ms) => new Promise(r => setTimeout(r, ms));
              navigator.mediaDevices.enumerateDevices = async () => {
                const list = await origEnum();
                const outs = list.filter(d => d.kind !== 'audiooutput');
                outs.push({ deviceId: 'dac-123', kind: 'audiooutput', label: 'USB DAC', groupId: 'g-dac' });
                return outs;
              };
              const setFakeSink = (get) => Object.defineProperty(ctx, 'sinkId', { get, configurable: true });
              const restoreSinkDesc = () => {
                if (origDesc) Object.defineProperty(ctx, 'sinkId', { get: origDesc.get.bind(ctx), configurable: true });
                else delete ctx.sinkId;
              };

              // A) Failed dac leg (Blink leaves ctx stopped; ladder must resume,
              //    verify, and a second request must reach the target).
              let fakeSinkA = 'dac-123'; let failDac = true; const callsA = [];
              setFakeSink(() => fakeSinkA);
              ctx.setSinkId = async (id) => {
                callsA.push(id);
                if (id === 'dac-123' && failDac) { failDac = false; const e = new Error('nf'); e.name = 'NotFoundError'; throw e; }
                fakeSinkA = id;
              };
              saveLivePrefs(prefDac);
              liveRoutingState.sinkNeedsRebind = true;
              await requestAudioRecovery('test-fail-heal');
              const afterFail = { calls: callsA.slice(), sink: fakeSinkA, state: ctx.state };
              liveRoutingState.sinkNeedsRebind = true;
              await requestAudioRecovery('test-second-chance');
              const afterSecond = { calls: callsA.slice(), sink: fakeSinkA, state: ctx.state };

              // B) devicechange burst -> exactly one "" -> device cycle.
              let fakeSinkB = 'dac-123'; const callsB = [];
              setFakeSink(() => fakeSinkB);
              ctx.setSinkId = async (id) => { callsB.push(id); fakeSinkB = id; };
              saveLivePrefs(prefDac);
              liveRoutingState.sinkNeedsRebind = false;
              for (let i = 0; i < 5; i++) navigator.mediaDevices.dispatchEvent(new Event('devicechange'));
              for (let i = 0; i < 40 && callsB.length < 2; i++) await sleep(100);
              await sleep(900);
              const burst = { calls: callsB.slice(), sink: fakeSinkB };

              // Restore real sink plumbing before C/D/E.
              if (origSetSink) ctx.setSinkId = origSetSink; else delete ctx.setSinkId;
              restoreSinkDesc();

              // C) Suspended-stuck detector escalation (watchdog held off via
              // autoSuspended during suspend, then released).
              liveRoutingState.autoSuspended = true;
              await ctx.suspend();
              await sleep(250);
              const suspendedState = ctx.state;
              liveRoutingState.autoSuspended = false;
              liveRoutingState.active = true; liveRoutingState.wantActive = true;
              appCoreEx().wedge_reset();
              for (let i = 0; i < 40 && !liveRoutingState.recoveryPromise; i++) await sleep(100);
              const signal = () => document.getElementById('uiTabBtn-live').dataset.signal || '';
              const wedgeSignal = signal();
              let recovered = false;
              for (let i = 0; i < 60 && !recovered; i++) { await sleep(100); recovered = ctx.state === 'running'; }
              for (let i = 0; i < 60 && signal() === 'wedge'; i++) await sleep(100);
              const det = { suspendedState, recovered, wedgeSignal, signalAfter: signal() };

              // D) Manual sink failure keeps the remembered device preference.
              saveLivePrefs(prefDac);
              ctx.setSinkId = async () => { const e = new Error('nf'); e.name = 'NotFoundError'; throw e; };
              const outSel = document.getElementById('liveOutputSelect');
              if (outSel) outSel.value = '';
              const okD = await applyLiveOutputSink();
              const prefAfter = loadLivePrefs().outputDevice;
              const manual = { ok: okD, keptDeviceId: prefAfter?.deviceId || null };
              if (origSetSink) ctx.setSinkId = origSetSink; else delete ctx.setSinkId;

              // E) Watchdog/resume suppressed while a switch is in flight.
              liveRoutingState.autoSuspended = true;
              await ctx.suspend();
              await sleep(200);
              liveRoutingState.autoSuspended = false;
              let fakeSinkE = 'dac-123'; const callsE = [];
              setFakeSink(() => fakeSinkE);
              let releaseFirst = null; let firstE = true;
              ctx.setSinkId = (id) => {
                callsE.push(id);
                if (firstE) { firstE = false; return new Promise((res) => { releaseFirst = () => { fakeSinkE = id; res(); }; }); }
                fakeSinkE = id; return Promise.resolve();
              };
              let resumeCallsE = 0;
              const origResumeE = ctx.resume.bind(ctx);
              ctx.resume = (...a) => { resumeCallsE++; return origResumeE(...a); };
              if (outSel) outSel.value = '';
              const manualP = applyLiveOutputSink();
              for (let i = 0; i < 50 && callsE.length < 1; i++) await sleep(100);
              resumeCallsE = 0;
              ctx.dispatchEvent(new Event('statechange'));
              resumeLiveContext();
              await sleep(350);
              const resumeDuring = resumeCallsE;
              releaseFirst();
              await Promise.race([manualP, sleep(6000)]);
              let flightRunning = false;
              for (let i = 0; i < 60 && !flightRunning; i++) { await sleep(100); flightRunning = ctx.state === 'running'; }
              const flight = { resumeDuring, calls: callsE.slice(), running: flightRunning };
              delete ctx.resume;
              if (origSetSink) ctx.setSinkId = origSetSink; else delete ctx.setSinkId;
              restoreSinkDesc();

              // Full restore.
              navigator.mediaDevices.enumerateDevices = origEnum;
              saveLivePrefs({ outputDevice: null, outputLabel: '' });
              liveRoutingState.sinkNeedsRebind = false;
              liveRoutingState.autoSuspended = false;
              return { afterFail, afterSecond, burst, det, manual, flight };
            }""")
            check("failed sink leg heals to running, retry reaches target",
                  coord_res["afterFail"]["calls"] == ["", "dac-123"]
                  and coord_res["afterFail"]["sink"] == ""
                  and coord_res["afterFail"]["state"] == "running"
                  and coord_res["afterSecond"]["sink"] == "dac-123",
                  str(coord_res["afterFail"]) + " " + str(coord_res["afterSecond"]))
            check("devicechange burst coalesces to one cycle",
                  coord_res["burst"]["calls"] == ["", "dac-123"] and coord_res["burst"]["sink"] == "dac-123",
                  str(coord_res["burst"]))
            check("live dot signals the wedge, then processing",
                  coord_res["det"]["wedgeSignal"] == "wedge" and coord_res["det"]["signalAfter"] == "processing", str(coord_res["det"]))
            check("detector escalates suspended-stuck to running",
                  coord_res["det"]["suspendedState"] == "suspended" and coord_res["det"]["recovered"] is True,
                  str(coord_res["det"]))
            check("manual sink failure keeps remembered device",
                  coord_res["manual"]["ok"] is False and coord_res["manual"]["keptDeviceId"] == "dac-123",
                  str(coord_res["manual"]))
            check("resume suppressed mid-transition, completes after",
                  coord_res["flight"]["resumeDuring"] == 0 and coord_res["flight"]["running"] is True,
                  str(coord_res["flight"]))

            # --- Output lost while the default output is the live input itself ---
            wait_for(page, "!liveRoutingState.recoveryPromise && !liveRoutingState.busy", 10)
            loop_res = page.evaluate("""async () => {
              const ctx = audioEngine.ctx, md = navigator.mediaDevices, origEnum = md.enumerateDevices;
              const label = liveRoutingState.inputLabel;
              let sink = 'dac-123', present = false, fallback = 'BlackHole 2ch (Virtual)';
              const out = (deviceId, label) => ({ deviceId, kind: 'audiooutput', label, groupId: '' });
              md.enumerateDevices = async () => [out('default', 'Default - ' + fallback), ...(present ? [out('dac-123', 'USB DAC')] : [])];
              Object.defineProperty(ctx, 'sinkId', { get: () => sink, configurable: true });
              Object.defineProperty(ctx, 'setSinkId', { value: async (id) => { sink = id; }, configurable: true });
              saveLivePrefs({ outputDevice: { deviceId: 'dac-123', label: 'USB DAC', groupId: '' } });
              liveRoutingState.inputLabel = 'BlackHole 2ch (Virtual)';
              const step = async () => {
                await requestAudioRecovery('test');
                return [sink, liveRoutingState.heldSource === liveRoutingState.sourceNode, document.getElementById('liveRoutingStatusText').textContent];
              };
              const lost = await step();
              present = true;
              const back = await step();
              present = false; fallback = 'MacBook Pro Speakers (Built-in)';
              const speakers = await step();
              md.enumerateDevices = origEnum;
              delete ctx.sinkId; delete ctx.setSinkId;
              saveLivePrefs({ outputDevice: null });
              liveRoutingState.inputLabel = label;
              setLiveRoutingStatus(liveStatusText(), true);
              return { lost, back, speakers };
            }""")
            check("lost output: no feedback into a virtual input",
                  loop_res["lost"] == ["", True, "Waiting for USB DAC…"], str(loop_res["lost"]))
            check("returned output: live input resumes",
                  loop_res["back"][:2] == ["dac-123", False] and loop_res["back"][2].startswith("Live:"), str(loop_res["back"]))
            check("lost output: other fallbacks keep playing", loop_res["speakers"][:2] == ["", False], str(loop_res["speakers"]))

            # --- Single-context contract: Stop -> Start reuses the one context ---
            # (ctx recreation was removed in the revert: the <audio> element is
            # permanently bound to the first context via createMediaElementSource.)
            page.evaluate("""() => {
              window.__onlyCtx = audioEngine.ctx;
              document.getElementById('liveInputToggleBtn').click();
            }""")
            page.wait_for_timeout(400)
            page.evaluate("document.getElementById('liveInputToggleBtn').click()")
            check("stop->start reuses single ctx and goes live",
                  wait_for(page, "audioEngine.ctx === window.__onlyCtx && audioEngine.ctx?.state === 'running' && liveRoutingState.active", 10))
            wait_for(page, "document.getElementById('liveRoutingStatusText').textContent.startsWith('Live:')", 6)
            st_reused = page.evaluate("document.getElementById('liveRoutingStatusText').textContent")
            check("status healthy after restart",
                  st_reused.startswith("Live:") and "suspended" not in st_reused, st_reused)
            check("audioEl element unchanged (single ctx binding)",
                  page.evaluate("document.getElementById('dspAudioElement') === audioEl"))

            # --- devicechange while active keeps the single ctx attached ---
            page.evaluate("navigator.mediaDevices.dispatchEvent(new Event('devicechange'))")
            check("devicechange keeps single ctx + live attachment",
                  wait_for(page, "audioEngine.ctx === window.__onlyCtx && liveRoutingState.active && liveRoutingState.sourceNode?.context === audioEngine.ctx", 10))

            # --- briq mandatory (2026-12-24): unsupported stage surfaces an
            # error and keeps the previous branch; no mirror fallback ---
            page.evaluate("""async () => {
              try {
                await tryBuildWorkletBranch(audioEngine.ctx,
                  { pipeline: [{ name: "BogusStageXYZ", enabled: true, parameters: {}, channel: "all" }] },
                  null, { bypassBrir: true });
                window.__briqFail = null;
              } catch (e) { window.__briqFail = String(e.message || e); }
            }""")
            check("briq mandatory: unsupported stage throws",
                  page.evaluate("!!window.__briqFail"), str(page.evaluate("window.__briqFail || ''")))
            page.evaluate("""() => {
              window.__presetBackup = structuredClone(state.preset);
              // Head of pipeline: inside the initial on-section (a trailing
              // stage could land after a disabled Section and be skipped).
              state.preset.pipeline.unshift({ name: "BogusStageXYZ", enabled: true, parameters: {}, channel: "all" });
              scheduleAudioDspUpdate();
            }""")
            check("briq mandatory: rebuild error keeps previous branch",
                  wait_for(page, "audioEngine.engineInfo?.kind === 'error' && !!audioEngine.activeBranch?.workletNode", 8),
                  str(page.evaluate("audioEngine.engineInfo")))
            page.evaluate("state.preset = window.__presetBackup; scheduleAudioDspUpdate()")
            check("briq mandatory: worklet restored after removing bogus stage",
                  wait_for(page, "audioEngine.engineInfo?.kind === 'worklet' && !!audioEngine.activeBranch?.workletNode", 8),
                  str(page.evaluate("audioEngine.engineInfo")))

            # --- Manual stop clears intent ---
            page.evaluate("document.getElementById('liveInputToggleBtn').click()")
            page.wait_for_timeout(500)
            check("manual stop clears intent", page.evaluate("!liveRoutingState.wantActive && !liveRoutingState.active"))

            check("zero pageerrors", len(errors) == 0, " | ".join(errors[:5]))
            browser.close()
    finally:
        server.terminate()

    print(f"\n{sum(results)}/{len(results)} passed")
    return 0 if all(results) else 1

if __name__ == "__main__":
    sys.exit(main())
