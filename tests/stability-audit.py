#!/usr/bin/env python3
"""Comprehensive Chrome memory, object-count, heap-snapshot, trace, and no-CDP
soak stability audit across major MyBRIR features. macOS only (uses `footprint`
and `proc_pid_rusage`).

Usage: python3 tests/stability-audit.py [--no-gate] [--skip-soak] [--port 8265] [--root DIR]
"""
import argparse, ctypes, json, math, os, re, shutil, struct, subprocess, sys, tempfile, time, wave
from collections import Counter, defaultdict
from playwright.sync_api import sync_playwright

HERE = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
NAMES = {
    "app-specific tag 16": "V8+WASM",
    "app-specific tag 14": "PartitionAlloc",
    "app-specific tag 13": "BlinkGC",
    "untagged (VM_ALLOCATE)": "untagged",
}
AUDIO_ARGS = [
    "--autoplay-policy=no-user-gesture-required",
    "--use-fake-device-for-media-stream",
    "--use-fake-ui-for-media-stream",
    "--enable-gpu-rasterization",
    "--use-angle=metal",
    "--mute-audio",
]


def footprint_detail(pid):
    if not pid:
        return 0.0, {}
    text = subprocess.run(["footprint", "-p", str(pid)], capture_output=True, text=True).stdout
    m = re.search(r"Footprint:\s+([\d.]+)\s*(KB|MB|GB)", text)
    total = round(float(m[1]) * {"KB": 1 / 1024, "MB": 1, "GB": 1024}[m[2]], 1) if m else 0.0
    cats = {}
    for size, unit, name in re.findall(r"^\s*(\d+) (KB|MB) +\d+ \w+ +\d+ \w+ +\d+ +(\S.*)$", text, re.M):
        mb = int(size) / (1024 if unit == "KB" else 1)
        if name != "TOTAL" and mb >= 3:
            cats[NAMES.get(name, name)] = round(mb, 1)
    return total, cats


def query_count(cdp, expr):
    try:
        proto = cdp.send("Runtime.evaluate", {"expression": expr})["result"]["objectId"]
        found = cdp.send("Runtime.queryObjects", {"prototypeObjectId": proto})["objects"]["objectId"]
        cnt = cdp.send("Runtime.callFunctionOn", {
            "objectId": found,
            "returnByValue": True,
            "functionDeclaration": "function() { return this.length; }",
        })["result"]["value"]
        cdp.send("Runtime.releaseObject", {"objectId": found})
        cdp.send("Runtime.releaseObject", {"objectId": proto})
        return cnt
    except Exception:
        return -1


def wasm_memories(cdp):
    try:
        proto = cdp.send("Runtime.evaluate", {"expression": "WebAssembly.Memory.prototype"})["result"]["objectId"]
        found = cdp.send("Runtime.queryObjects", {"prototypeObjectId": proto})["objects"]["objectId"]
        vals = sorted(cdp.send("Runtime.callFunctionOn", {
            "objectId": found,
            "returnByValue": True,
            "functionDeclaration": "function() { return this.map(m => Math.round(m.buffer.byteLength / 104857.6) / 10); }",
        })["result"]["value"], reverse=True)
        cdp.send("Runtime.releaseObject", {"objectId": found})
        cdp.send("Runtime.releaseObject", {"objectId": proto})
        return vals
    except Exception:
        return []


def collect_gc(cdp, page, times=3):
    for _ in range(times):
        cdp.send("HeapProfiler.collectGarbage")
        page.wait_for_timeout(150)


def snap(page, cdp, pid, gpu_pid, label):
    collect_gc(cdp, page)
    m = {x["name"]: x["value"] for x in cdp.send("Performance.getMetrics")["metrics"]}
    hu = cdp.send("Runtime.getHeapUsage")
    fp, cats = footprint_detail(pid)
    gpu_mb, _ = footprint_detail(gpu_pid)
    out = {
        "stage": label,
        "fpMB": fp,
        "gpuMB": gpu_mb,
        "cats": cats,
        "jsMB": round(m.get("JSHeapUsedSize", 0) / 1048576, 2),
        "abMB": round(hu.get("backingStorageSize", 0) / 1048576, 2),
        "nodes": int(m.get("Nodes", 0)),
        "listeners": int(m.get("JSEventListeners", 0)),
        "workletNodes": query_count(cdp, "AudioWorkletNode.prototype"),
        "audioCtxs": query_count(cdp, "BaseAudioContext.prototype"),
        "idbConns": query_count(cdp, "IDBDatabase.prototype"),
        "workers": len(page.workers),
        "wasmMB": wasm_memories(cdp),
        "domElems": page.evaluate("document.getElementsByTagName('*').length"),
    }
    print(json.dumps(out), flush=True)
    return out


def count_detached(cdp):
    chunks = []
    def on_chunk(p):
        chunks.append(p["chunk"])
    cdp.on("HeapProfiler.addHeapSnapshotChunk", on_chunk)
    cdp.send("HeapProfiler.takeHeapSnapshot", {"reportProgress": False, "treatGlobalObjectsAsRoots": True})
    cdp.remove_listener("HeapProfiler.addHeapSnapshotChunk", on_chunk)
    data = json.loads("".join(chunks))
    strings = data["strings"]
    nodes = data["nodes"]
    nf = data["snapshot"]["meta"]["node_fields"]
    stride, name_i = len(nf), nf.index("name")
    detached, detached_names = 0, {}
    for i in range(0, len(nodes), stride):
        nm = strings[nodes[i + name_i]]
        if nm.startswith("Detached "):
            detached += 1
            detached_names[nm] = detached_names.get(nm, 0) + 1
    return {"detachedTotal": detached, "topDetached": sorted(detached_names.items(), key=lambda x: -x[1])[:8]}


def run_trace(cdp, page, label, action_fn, duration_ms=4000):
    events, done = [], []
    def on_data(p):
        events.extend(p.get("value", []))
    def on_done(_):
        done.append(True)
    cdp.on("Tracing.dataCollected", on_data)
    cdp.on("Tracing.tracingComplete", on_done)
    cdp.send("Tracing.start", {
        "categories": "devtools.timeline,blink,cc,v8.execute,disabled-by-default-devtools.timeline",
        "transferMode": "ReportEvents",
    })
    if action_fn:
        action_fn()
    if duration_ms > 0:
        page.wait_for_timeout(duration_ms)
    cdp.send("Tracing.end")
    for _ in range(120):
        if done:
            break
        page.wait_for_timeout(50)
    cdp.remove_listener("Tracing.dataCollected", on_data)
    cdp.remove_listener("Tracing.tracingComplete", on_done)

    counts = Counter()
    durs = defaultdict(float)
    interesting = {
        "PaintArtifactCompositor::Update", "UpdateLayoutTree", "Layout", "Paint",
        "CompositeLayers", "PrePaint", "UpdateLayerTree", "TimerFire", "FireAnimationFrame",
        "MajorGC", "MinorGC", "RunTask",
    }
    long_tasks = []
    for e in events:
        nm = e.get("name", "")
        ph = e.get("ph", "")
        dur = e.get("dur", 0) / 1000.0
        if ph in ("X", "I"):
            if nm in interesting:
                counts[nm] += 1
                durs[nm] += dur
            if nm == "RunTask" and dur >= 16.0:
                long_tasks.append(round(dur, 1))
    summary = {k: {"n": counts[k], "ms": round(durs[k], 2)} for k in sorted(counts) if counts[k] > 0}
    summary["longTasks"] = len(long_tasks)
    print(f"TRACE {label}: {json.dumps(summary)}", flush=True)
    return summary


def find_pid(pattern, profile, page=None):
    pids = [int(x) for x in subprocess.run(["pgrep", "-f", f"{pattern}.*{profile}"], capture_output=True, text=True).stdout.split()]
    if not pids:
        return None
    if len(pids) == 1 or page is None:
        return pids[0]
    def instr(x):
        buf = (ctypes.c_uint64 * 64)()
        ctypes.CDLL(None).proc_pid_rusage(x, 4, ctypes.byref(buf))
        return buf[31]
    b0 = {x: instr(x) for x in pids}
    page.evaluate("() => { const t = performance.now(); while (performance.now() - t < 400); }")
    return max(pids, key=lambda x: instr(x) - b0[x])


def hover_sweep(page, steps=60):
    box = page.locator("#frCanvas").bounding_box()
    if not box:
        return
    y = box["y"] + box["height"] * 0.45
    x0 = box["x"] + 65
    x1 = box["x"] + box["width"] - 30
    for i in range(steps):
        x = x0 + (x1 - x0) * (i / max(steps - 1, 1))
        page.mouse.move(x, y)
        page.wait_for_timeout(12)


def run_nocdp_soak(port, brir):
    """Run surround 10x + 20 s live soak WITHOUT CDP attached to verify real PartitionAlloc stability."""
    profile = tempfile.mkdtemp(prefix="stability-soak-")
    res = {}
    try:
        with sync_playwright() as p:
            ctx = p.chromium.launch_persistent_context(
                profile, headless=True, channel="chromium",
                viewport={"width": 1440, "height": 860}, device_scale_factor=2,
                args=AUDIO_ARGS,
            )
            page = ctx.pages[0]
            page.route("**/*", lambda r: r.continue_() if f"127.0.0.1:{port}" in r.request.url else r.abort())
            url = f"http://127.0.0.1:{port}/index.html"
            page.goto(url); page.wait_for_timeout(2000)
            page.reload(); page.wait_for_timeout(2500)
            pid = find_pid("type=renderer", profile, page)

            page.evaluate("""async (brir) => {
                loadFactoryPreset();
                await new Promise(r => setTimeout(r, 800));
                const b = await (await fetch(encodeURI('test_suite/' + brir))).arrayBuffer();
                await handleBrirFiles([new File([b], brir, { type: 'audio/wav' })]);
                await new Promise(r => setTimeout(r, 1200));
                await startLiveInput();
            }""", brir)
            page.wait_for_function("liveRoutingState.active", timeout=15000)
            page.wait_for_timeout(2000)
            res["live_t0"], _ = footprint_detail(pid)

            page.evaluate("""() => {
                const taps = 26424, f = new Float32Array(16 * taps);
                for (let p = 0; p < 16; p++) for (let i = 0; i < taps; i++) f[p * taps + i] = 0.2 * (Math.random() - 0.5) * Math.exp(-i / 5000);
                window.__testSurround = f;
            }""")
            for _ in range(10):
                page.evaluate("""async () => {
                    setUpmix71BrirSetData(window.__testSurround, audioEngine.ctx.sampleRate);
                    state.upmix71.brirSetMeta = { key: 'test', fs: audioEngine.ctx.sampleRate, taps: 26424 };
                    state.upmix71.source = 'brir';
                    state.upmix71.live = true;
                    await setUpmix71Enabled(true);
                }""")
                page.wait_for_function("upmix71StageBackend() === 'WASM'", timeout=15000)
                page.evaluate("async () => { await setUpmix71Enabled(false); }")
                page.wait_for_timeout(150)
            page.evaluate("delete window.__testSurround")
            page.wait_for_timeout(6000)
            res["after_surround_10x"], _ = footprint_detail(pid)

            page.wait_for_timeout(20000)
            res["after_live_soak_20s"], _ = footprint_detail(pid)
            ctx.close()
    finally:
        shutil.rmtree(profile, ignore_errors=True)
    print("NOCDP_SOAK:", json.dumps(res), flush=True)
    return res


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--root", default=HERE)
    ap.add_argument("--port", type=int, default=8265)
    ap.add_argument("--no-gate", action="store_true")
    ap.add_argument("--skip-soak", action="store_true")
    args = ap.parse_args()

    server = subprocess.Popen(
        [sys.executable, "-m", "http.server", str(args.port), "--bind", "127.0.0.1"],
        cwd=args.root, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL,
    )
    profile = tempfile.mkdtemp(prefix="stability-audit-")
    tmp = tempfile.mkdtemp(prefix="stability-wav-")
    tone = os.path.join(tmp, "tone.wav")
    with wave.open(tone, "wb") as w:
        w.setparams((2, 2, 48000, 0, "NONE", ""))
        w.writeframes(b"".join(struct.pack("<hh", *[int(8000 * math.sin(i * 0.05))] * 2) for i in range(48000 * 10)))

    stages, traces, errors = {}, {}, []
    det_0, det_end, spatial_canvas_after = {}, {}, None
    brir = next(f for f in os.listdir(f"{HERE}/test_suite") if f.startswith("BRIR"))
    brir_path = os.path.join(HERE, "test_suite", brir)
    soak = {}
    try:
        time.sleep(0.5)
        with sync_playwright() as p:
            ctx = p.chromium.launch_persistent_context(
                profile, headless=True, channel="chromium",
                viewport={"width": 1440, "height": 860}, device_scale_factor=2,
                args=AUDIO_ARGS,
            )
            page = ctx.pages[0]
            page.on("pageerror", lambda e: errors.append(str(e)))
            page.route("**/*", lambda r: r.continue_() if f"127.0.0.1:{args.port}" in r.request.url else r.abort())
            url = f"http://127.0.0.1:{args.port}/index.html"
            page.goto(url); page.wait_for_timeout(2000)
            page.reload(); page.wait_for_timeout(2500)
            cdp = ctx.new_cdp_session(page)
            cdp.send("Performance.enable")
            cdp.send("HeapProfiler.enable")
            pid = find_pid("type=renderer", profile, page)
            gpu_pid = find_pid("type=gpu-process", profile)

            page.evaluate("""async (brir) => {
                loadFactoryPreset();
                await new Promise(r => setTimeout(r, 800));
                const b = await (await fetch(encodeURI('test_suite/' + brir))).arrayBuffer();
                await handleBrirFiles([new File([b], brir, { type: 'audio/wav' })]);
                await new Promise(r => setTimeout(r, 1200));
            }""", brir)
            page.wait_for_function("state.brirLoaded")
            page.wait_for_timeout(4000)

            stages["baseline"] = snap(page, cdp, pid, gpu_pid, "0_baseline")
            det_0 = count_detached(cdp)
            print("DET_0:", json.dumps(det_0), flush=True)

            # 1. live_8x
            for _ in range(8):
                page.evaluate("startLiveInput()")
                page.wait_for_function("liveRoutingState.active", timeout=15000)
                page.wait_for_timeout(200)
                page.evaluate("stopLiveInput()")
                page.wait_for_function("!liveRoutingState.active", timeout=10000)
                page.wait_for_timeout(150)
            stages["live_8x"] = snap(page, cdp, pid, gpu_pid, "1_live_8x")

            # 2. surround_10x
            page.evaluate("""() => {
                const taps = 26424, f = new Float32Array(16 * taps);
                for (let p = 0; p < 16; p++) for (let i = 0; i < taps; i++) f[p * taps + i] = 0.2 * (Math.random() - 0.5) * Math.exp(-i / 5000);
                window.__testSurround = f;
            }""")
            for _ in range(10):
                page.evaluate("""async () => {
                    setUpmix71BrirSetData(window.__testSurround, audioEngine.ctx.sampleRate);
                    state.upmix71.brirSetMeta = { key: 'test', fs: audioEngine.ctx.sampleRate, taps: 26424 };
                    state.upmix71.source = 'brir';
                    state.upmix71.live = true;
                    await setUpmix71Enabled(true);
                }""")
                page.wait_for_function("upmix71StageBackend() === 'WASM'", timeout=15000)
                page.evaluate("async () => { await setUpmix71Enabled(false); }")
                page.wait_for_timeout(150)
            page.evaluate("delete window.__testSurround")
            page.wait_for_timeout(5500)
            stages["surround_10x"] = snap(page, cdp, pid, gpu_pid, "2_surround_10x")

            # 3. peq_undo
            for _ in range(8):
                page.evaluate("""() => {
                    updatePeqBand(0, 0, 'g', (Math.random() * 6 - 3));
                    updatePeqBand(0, 1, 'f', 120 + Math.round(Math.random() * 400));
                    document.getElementById('addPeqBlockBtn')?.click();
                }""")
                page.wait_for_timeout(80)
                page.evaluate("() => { const idx = state.preset.pipeline.length - 1; removePipelineStage(idx); }")
                page.wait_for_timeout(80)
            page.wait_for_timeout(1200)
            for _ in range(3):
                page.evaluate("loadFactoryPreset()")
                page.wait_for_timeout(200)
            page.wait_for_timeout(1200)
            page.evaluate("() => { for (let i = 0; i < 4; i++) if (!undoBtn.disabled) undoBtn.click(); }")
            page.wait_for_timeout(250)
            page.evaluate("() => { for (let i = 0; i < 4; i++) if (!redoBtn.disabled) redoBtn.click(); }")
            page.wait_for_timeout(500)
            stages["peq_undo"] = snap(page, cdp, pid, gpu_pid, "3_peq_undo")

            # 4. graph_resize_20x
            for w, h in [(1200, 750), (1440, 860), (1000, 700), (1440, 860)] * 5:
                page.set_viewport_size({"width": w, "height": h})
                page.wait_for_timeout(60)
            page.evaluate("""() => {
                for (let i = 0; i < 20; i++) {
                    document.getElementById('zoomInBtn')?.click();
                    document.getElementById('zoomOutBtn')?.click();
                }
                document.getElementById('resetViewBtn')?.click();
            }""")
            page.wait_for_timeout(300)
            stages["graph_resize_20x"] = snap(page, cdp, pid, gpu_pid, "4_graph_resize_20x")

            # 5. brir_window_6x
            for win_val in ["20ms", "50ms", "full", "20ms", "50ms", "full"]:
                page.evaluate("(v) => { brirTimeWindow.value = v; brirTimeWindow.dispatchEvent(new Event('change', { bubbles: true })); }", win_val)
                page.wait_for_timeout(350)
            page.wait_for_timeout(4000)
            stages["brir_window_6x"] = snap(page, cdp, pid, gpu_pid, "5_brir_window_6x")

            # 6. file_player_5x
            for _ in range(5):
                page.set_input_files("#audioFileInput", tone)
                page.wait_for_timeout(200)
                page.evaluate("selectAudioTrack(audioEngine.tracks.length - 1, false)")
                page.wait_for_timeout(250)
                page.evaluate("audioPlayPauseBtn.click()")
                page.wait_for_timeout(300)
                page.evaluate("audioPlayPauseBtn.click()")
                page.evaluate("unloadAudioBtn.click()")
                page.wait_for_timeout(150)
            stages["file_player_5x"] = snap(page, cdp, pid, gpu_pid, "6_file_player_5x")

            # 7. tabs_spatial_theme_8x
            for i in range(8):
                for tab in ["live", "spatial", "mushra", "analyze"]:
                    page.evaluate("(t) => document.getElementById('uiTabBtn-' + t)?.click()", tab)
                    page.wait_for_timeout(100)
                page.emulate_media(color_scheme="light" if i % 2 == 0 else "dark")
                page.wait_for_timeout(200)
            page.emulate_media(color_scheme="dark")
            page.wait_for_timeout(600)
            stages["tabs_spatial_theme_8x"] = snap(page, cdp, pid, gpu_pid, "7_tabs_spatial_theme_8x")

            # 8. mushra_2x
            page.set_input_files("#audioFileInput", tone)
            page.wait_for_timeout(250)
            page.evaluate("selectAudioTrack(audioEngine.tracks.length - 1, false)")
            page.wait_for_timeout(300)
            page.evaluate("document.getElementById('uiTabBtn-mushra')?.click()")
            for _ in range(2):
                page.evaluate("mushraGenerateBtn.click()")
                page.wait_for_function("document.querySelectorAll('#mushraDeckGrid [data-listen]').length >= 4", timeout=30000)
                page.wait_for_timeout(400)
                for k in ["A", "B", "C", "D"]:
                    page.evaluate("(k) => document.querySelector(`#mushraDeckGrid [data-listen='${k}']`)?.click()", k)
                    page.wait_for_timeout(200)
                page.evaluate("mushraRevealBtn.click()")
                page.wait_for_timeout(200)
                page.evaluate("mushraExitAuditionBtn.click()")
                page.wait_for_timeout(250)
            page.evaluate("document.getElementById('uiTabBtn-analyze')?.click()")
            page.wait_for_timeout(4500)
            stages["mushra_2x"] = snap(page, cdp, pid, gpu_pid, "8_mushra_2x")

            # 9. recorder_3x (MSTP path)
            page.evaluate("document.getElementById('uiTabBtn-live')?.click()")
            page.evaluate("startLiveInput()")
            page.wait_for_function("liveRoutingState.active", timeout=15000)
            page.evaluate("recFormatSelect.value = 'wav:32'; recFormatSelect.dispatchEvent(new Event('change'))")
            for _ in range(3):
                page.evaluate("recToggleBtn.click()")
                page.wait_for_timeout(700)
                page.evaluate("recToggleBtn.click()")
                page.wait_for_function(
                    "document.getElementById('recToggleBtn').textContent.trim() === 'Record' && !document.getElementById('recToggleBtn').disabled",
                    timeout=15000,
                )
                page.wait_for_timeout(250)
            page.evaluate("stopLiveInput()")
            page.wait_for_timeout(400)
            stages["recorder_3x"] = snap(page, cdp, pid, gpu_pid, "9_recorder_3x")

            # 10. autoeq_simplify_apo_lib
            page.evaluate("document.getElementById('uiTabBtn-analyze')?.click()")
            page.wait_for_timeout(200)
            page.evaluate("document.getElementById('graphAutoEqBtn')?.click()")
            page.wait_for_timeout(250)
            page.evaluate("document.getElementById('consolidateMainEqBtn')?.click()")
            page.wait_for_timeout(200)
            page.evaluate("document.getElementById('tabApoWorkbench')?.click()")
            page.wait_for_timeout(150)
            page.evaluate("document.getElementById('tabEffeTuneWorkbench')?.click()")
            page.wait_for_timeout(150)
            page.evaluate("""() => {
                const det = document.getElementById('presetLibraryPanel')?.closest('details');
                if (det) det.open = true;
            }""")
            page.wait_for_timeout(200)
            page.evaluate("document.getElementById('libFactoryBtn')?.click()")
            page.wait_for_timeout(300)
            page.evaluate("""() => {
                const det = document.getElementById('presetLibraryPanel')?.closest('details');
                if (det) det.open = false;
            }""")
            page.wait_for_timeout(200)
            stages["autoeq_simplify_apo_lib"] = snap(page, cdp, pid, gpu_pid, "10_autoeq_simplify_apo_lib")

            # 11. graph_hover_drag_menu
            hover_sweep(page, 60)
            box = page.locator("#frCanvas").bounding_box()
            if box:
                cx, cy = box["x"] + box["width"] * 0.45, box["y"] + box["height"] * 0.45
                page.mouse.move(cx, cy)
                page.mouse.down()
                page.mouse.move(cx + 25, cy - 20, steps=5)
                page.mouse.up()
                page.wait_for_timeout(100)
                page.mouse.click(cx + 25, cy - 20, button="right")
                page.wait_for_timeout(100)
                page.keyboard.press("Escape")
            page.wait_for_timeout(250)
            stages["graph_hover_drag_menu"] = snap(page, cdp, pid, gpu_pid, "11_graph_hover_drag_menu")

            # 12. room_drawer_custom_wav
            page.evaluate("document.querySelector('[data-drawer=\"room\"]')?.click()")
            page.wait_for_timeout(200)
            page.evaluate("document.getElementById('roomSort')?.click()")
            page.wait_for_timeout(150)
            page.evaluate("document.getElementById('roomSort')?.click()")
            page.wait_for_timeout(150)
            page.set_input_files("#ashCustomRoomInput", brir_path)
            page.wait_for_timeout(600)
            page.evaluate("document.querySelector('[data-drawer=\"files\"]')?.click()")
            page.wait_for_timeout(300)
            stages["room_drawer_custom_wav"] = snap(page, cdp, pid, gpu_pid, "12_room_drawer_custom_wav")

            # 13. spatial_canvas_layouts
            page.evaluate("document.getElementById('uiTabBtn-spatial')?.click()")
            page.wait_for_timeout(300)
            page.evaluate("document.querySelector('[data-drawer=\"renderer\"]')?.click()")
            page.wait_for_timeout(200)
            for lay in ["5.1", "7.1.4", "9.1.6", "22.2", "7.1.4"]:
                page.evaluate("(v) => { const el = document.getElementById('spatialLayoutSelect'); if (el) { el.value = v; el.dispatchEvent(new Event('change', { bubbles: true })); } }", lay)
                page.wait_for_timeout(200)
            page.evaluate("document.getElementById('uiTabBtn-analyze')?.click()")
            page.wait_for_timeout(400)
            spatial_canvas_after = page.evaluate("""() => {
                return ['spatialRoomCanvas', 'spatialSoundCanvas', 'spatialCanvas'].map(id => {
                    const el = document.getElementById(id);
                    return el ? el.width : 0;
                });
            }""")
            print("SPATIAL_CANVAS_AFTER_LEAVE:", spatial_canvas_after, flush=True)
            stages["spatial_canvas_layouts"] = snap(page, cdp, pid, gpu_pid, "13_spatial_canvas_layouts")

            # 14. live_limiter_dsp
            page.evaluate("startLiveInput()")
            page.wait_for_function("liveRoutingState.active", timeout=15000)
            page.wait_for_timeout(1200)
            for _ in range(3):
                page.evaluate("document.getElementById('audioLimiterBtn')?.click()")
                page.wait_for_timeout(250)
                page.evaluate("document.getElementById('audioLimiterBtn')?.click()")
                page.wait_for_timeout(1200)
            for _ in range(3):
                page.evaluate("document.getElementById('audioDspToggleBtn')?.click()")
                page.wait_for_timeout(250)
                page.evaluate("document.getElementById('audioDspToggleBtn')?.click()")
                page.wait_for_timeout(250)
            page.evaluate("stopLiveInput()")
            page.wait_for_timeout(600)
            stages["live_limiter_dsp"] = snap(page, cdp, pid, gpu_pid, "14_live_limiter_dsp")

            # 15. responsive_popovers
            for _ in range(3):
                page.set_viewport_size({"width": 800, "height": 900})
                page.wait_for_timeout(150)
                page.set_viewport_size({"width": 1440, "height": 860})
                page.wait_for_timeout(150)
            for btn in ["displayPopoverBtn", "sumPopoverBtn", "effetunePopoverBtn"]:
                page.evaluate("(id) => document.getElementById(id)?.click()", btn)
                page.wait_for_timeout(120)
                page.evaluate("(id) => document.getElementById(id)?.click()", btn)
                page.wait_for_timeout(120)
            stages["responsive_popovers"] = snap(page, cdp, pid, gpu_pid, "15_responsive_popovers")

            # 16. recorder_worklet_fallback (multi-codec without MediaStreamTrackProcessor)
            page.evaluate("() => { delete window.MediaStreamTrackProcessor; }")
            page.evaluate("document.getElementById('uiTabBtn-live')?.click()")
            page.evaluate("startLiveInput()")
            page.wait_for_function("liveRoutingState.active", timeout=15000)
            for fmt in ["wav:24", "flac:24", "mp3:320", "opus:256"]:
                page.evaluate("(v) => { recFormatSelect.value = v; recFormatSelect.dispatchEvent(new Event('change')); }", fmt)
                page.evaluate("recToggleBtn.click()")
                page.wait_for_timeout(700)
                page.evaluate("recToggleBtn.click()")
                page.wait_for_function(
                    "document.getElementById('recToggleBtn').textContent.trim() === 'Record' && !document.getElementById('recToggleBtn').disabled",
                    timeout=20000,
                )
                page.wait_for_timeout(200)
            page.evaluate("stopLiveInput()")
            page.wait_for_timeout(1500)
            stages["recorder_worklet_fallback"] = snap(page, cdp, pid, gpu_pid, "16_recorder_worklet_fallback")

            # 17. mushra_room_wav
            page.evaluate("document.getElementById('uiTabBtn-mushra')?.click()")
            page.wait_for_timeout(250)
            page.evaluate("document.getElementById('mushraModeBrirBtn')?.click()")
            page.wait_for_timeout(200)
            page.evaluate("() => { const s = document.getElementById('mushraBrirSource'); if (s) { s.value = 'files'; s.dispatchEvent(new Event('change', { bubbles: true })); } }")
            page.wait_for_timeout(150)
            page.set_input_files("#mushraBrirFilesInput", [brir_path])
            page.wait_for_timeout(500)
            page.evaluate("document.getElementById('uiTabBtn-analyze')?.click()")
            page.wait_for_timeout(400)
            stages["mushra_room_wav"] = snap(page, cdp, pid, gpu_pid, "17_mushra_room_wav")

            det_end = count_detached(cdp)
            print("DET_END:", json.dumps(det_end), "workers:", len(page.workers), flush=True)

            # Trace pass (settle after actions and clear toasts so steady-state traces measure steady-state)
            page.evaluate("startLiveInput()")
            page.wait_for_function("liveRoutingState.active", timeout=15000)
            page.evaluate("document.getElementById('uiTabBtn-analyze')?.click()")
            page.wait_for_timeout(3500)
            page.evaluate("document.querySelectorAll('#toastContainer > *').forEach(e => e.remove())")
            page.wait_for_timeout(300)
            traces["live_graph"] = run_trace(cdp, page, "live_graph", None, 4000)
            traces["graph_hover"] = run_trace(cdp, page, "graph_hover", lambda: hover_sweep(page, 60), 200)
            page.evaluate("document.getElementById('uiTabBtn-live')?.click()")
            page.wait_for_timeout(500)
            traces["live_tab"] = run_trace(cdp, page, "live_tab", None, 4000)
            traces["theme_switch"] = run_trace(cdp, page, "theme_switch", lambda: page.emulate_media(color_scheme="light"), 1200)
            page.emulate_media(color_scheme="dark")
            page.evaluate("stopLiveInput(); document.getElementById('uiTabBtn-analyze')?.click()")
            page.wait_for_timeout(400)
            page.evaluate("audioPlayPauseBtn.click()")
            page.wait_for_function("!audioEl.paused", timeout=15000)
            page.evaluate("document.querySelectorAll('#toastContainer > *').forEach(e => e.remove())")
            page.wait_for_timeout(500)
            traces["file_play_graph"] = run_trace(cdp, page, "file_play_graph", None, 4000)
            page.evaluate("audioPlayPauseBtn.click()")
            ctx.close()

        if not args.skip_soak:
            soak = run_nocdp_soak(args.port, brir)
    finally:
        server.terminate()
        shutil.rmtree(profile, ignore_errors=True)
        shutil.rmtree(tmp, ignore_errors=True)

    print("PAGEERRORS:", errors, flush=True)
    if args.no_gate:
        return 1 if errors else 0

    fails = []
    def check(name, ok, detail=""):
        print("PASS" if ok else "FAIL", name, "" if ok else detail, flush=True)
        if not ok:
            fails.append(name)

    check("no page errors", not errors, errors)
    check("no detached DOM nodes at end", det_end.get("detachedTotal", -1) == 0, det_end)
    check("idbConns <= 3 across all stages", max(s["idbConns"] for s in stages.values()) <= 3,
          {k: v["idbConns"] for k, v in stages.items()})
    check("audioCtxs <= 2 across all stages", max(s["audioCtxs"] for s in stages.values()) <= 2,
          {k: v["audioCtxs"] for k, v in stages.items()})
    check("workletNodes <= 2 across all stages", max(s["workletNodes"] for s in stages.values()) <= 2,
          {k: v["workletNodes"] for k, v in stages.items()})
    check("workers == 0 after recorder stages",
          stages["recorder_3x"]["workers"] == 0 and stages["recorder_worklet_fallback"]["workers"] == 0,
          (stages["recorder_3x"]["workers"], stages["recorder_worklet_fallback"]["workers"]))
    check("spatial canvas released after leaving tab",
          spatial_canvas_after == [0, 0, 0], spatial_canvas_after)
    fp_trace = traces["file_play_graph"]
    check("file_play_graph Layout <= 5", fp_trace.get("Layout", {}).get("n", 0) <= 5, fp_trace.get("Layout"))
    check("file_play_graph PaintArtifactCompositor::Update == 0",
          fp_trace.get("PaintArtifactCompositor::Update", {}).get("n", 0) == 0,
          fp_trace.get("PaintArtifactCompositor::Update"))
    lg_trace = traces["live_graph"]
    check("live_graph Layout == 0", lg_trace.get("Layout", {}).get("n", 0) == 0, lg_trace.get("Layout"))
    check("live_graph Paint == 0", lg_trace.get("Paint", {}).get("n", 0) == 0, lg_trace.get("Paint"))
    check("live_graph PaintArtifactCompositor::Update == 0",
          lg_trace.get("PaintArtifactCompositor::Update", {}).get("n", 0) == 0,
          lg_trace.get("PaintArtifactCompositor::Update"))
    lt_trace = traces["live_tab"]
    check("live_tab PaintArtifactCompositor::Update <= 3",
          lt_trace.get("PaintArtifactCompositor::Update", {}).get("n", 0) <= 3,
          lt_trace.get("PaintArtifactCompositor::Update"))
    check("live_tab Paint <= 15", lt_trace.get("Paint", {}).get("n", 0) <= 15, lt_trace.get("Paint"))
    th_trace = traces["theme_switch"]
    check("theme_switch Paint <= 30", th_trace.get("Paint", {}).get("n", 0) <= 30, th_trace.get("Paint"))
    check("theme_switch PaintArtifactCompositor::Update <= 1",
          th_trace.get("PaintArtifactCompositor::Update", {}).get("n", 0) <= 1,
          th_trace.get("PaintArtifactCompositor::Update"))
    gh_trace = traces["graph_hover"]
    check("graph_hover Layout == 0", gh_trace.get("Layout", {}).get("n", 0) == 0, gh_trace.get("Layout"))
    check("graph_hover Paint == 0", gh_trace.get("Paint", {}).get("n", 0) == 0, gh_trace.get("Paint"))
    check("graph_hover PaintArtifactCompositor::Update <= 1",
          gh_trace.get("PaintArtifactCompositor::Update", {}).get("n", 0) <= 1,
          gh_trace.get("PaintArtifactCompositor::Update"))
    check("graph_hover longTasks == 0", gh_trace.get("longTasks", 0) == 0, gh_trace.get("longTasks"))
    if soak:
        drift = soak["after_live_soak_20s"] - soak["after_surround_10x"]
        check("nocdp live 20s soak drift <= 10 MB", drift <= 10.0, soak)
    return 1 if fails else 0


if __name__ == "__main__":
    sys.exit(main())
