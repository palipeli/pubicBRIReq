#!/usr/bin/env python3
"""README BRIR synthesis benchmark: upstream ASH-Toolset (Python) vs MyBRIR.

Same SADIE-KEMAR listener, settings and five configurations in both engines:
AS-043 low/medium/high spatial resolution, AS-003 long room, AS-015 5-sector
studio. Upstream runs in its own checkout/venv; MyBRIR runs in headless
Chromium (Playwright) with the Rust/WASM worker pool, as a returning visitor
(page isolated by the service worker, so shared memory) with WebGPU.
--no-gpu measures the WASM path. Medians of warm runs.

Usage:
  python3 tests/readme-ash-bench.py \
      --upstream ~/Public/ASH-Toolset --reps 3 --out /tmp/ash-bench.json
"""
import argparse, json, os, statistics, subprocess, sys, tempfile, time
from playwright.sync_api import sync_playwright

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
PORT = 8171
URL = f"http://127.0.0.1:{PORT}/index.html"
UPSTREAM_COMMIT = "8e36665b24880e4abd73f6dd924f1d839a2aab0e"

CONFIGS = [
    {"key": "low", "label": "AS-043\nlow res", "space": "AS-043", "res": 0},
    {"key": "medium", "label": "AS-043\nmedium res", "space": "AS-043", "res": 1},
    {"key": "high", "label": "AS-043\nhigh res", "space": "AS-043", "res": 2},
    {"key": "long", "label": "AS-003\nlong room", "space": "AS-003", "res": 0},
    {"key": "5sector", "label": "AS-015\n5-sector", "space": "AS-015", "res": 0},
]

UPSTREAM_PY = r"""
import json, sys, time
sys.path.insert(0, sys.argv[1])
from ash_toolset import constants as CN
from ash_toolset import helper_functions as hf
from ash_toolset import brir_generation as BG
hf.check_stop_thread = lambda gui_logger=None: False
out_path, reps, warm, configs_json = sys.argv[2], int(sys.argv[3]), int(sys.argv[4]), sys.argv[5]
configs = json.loads(configs_json)
base = dict(
 brir_hrtf_type='Dummy Head / Head & Torso Simulator', brir_hrtf_dataset='SADIE',
 brir_hrtf='KEMAR (SADIE)', brir_hrtf_short='SADIE-KEMAR',
 room_target='Flat', direct_gain_db=3.0,
 brir_hp_comp=CN.HP_COMP_LIST[2], brir_elf=CN.ELF_LIST[0],
 sub_response=CN.SUB_RESPONSE_LIST_GUI[12], sub_response_short=CN.SUB_RESPONSE_LIST_SHORT[12],
 hp_rolloff_comp=False, fb_filtering=True, hrtf_symmetry=CN.HRTF_SYM_LIST[0],
 hrtf_low_freq_suppression=True, er_delay_time=0.5,
 hrtf_polarity=CN.HRTF_POLARITY_LIST[0],
 hrtf_direction_misalign_comp=CN.HRTF_DIRECTION_FIX_LIST_GUI[0],
 hrtf_df_cal_mode=CN.HRTF_DF_CAL_MODE_LIST[0], reverb_tail_crop_db=-90.0,
 brir_df_cal_mode=CN.BRIR_DF_CAL_MODE_LIST[0], brir_max_length=CN.N_FFT_L,
 octave_smoothing_n=6, brir_df_cal_factor=1.0, gen_fir_length=4096,
 brir_df_cal_low_f=10, brir_df_cal_high_f=19500,
 hrtf_suppression_fc=120, hrtf_suppression_zero_phase=True,
 samp_freq_int=48000, bit_depth=24, fde_brir_spat_res='High',
)
results = {}
for cfg in configs:
    row = [r for r in CN.reverb_data if r['id'] == cfg['space']][0]
    meta = dict(base)
    meta['ac_space_gui'] = row['name_gui']
    meta['crossover_f'] = row['f_crossover']
    times = []
    for i in range(reps + warm):  # warm-up runs not timed
        t = time.perf_counter()
        arr, status = BG.generate_integrated_brir('bench', spatial_res=cfg['res'],
                                                  report_progress=0, gui_logger=None,
                                                  brir_meta_dict=meta)
        dt = time.perf_counter() - t
        if status != 0:
            raise RuntimeError(f"upstream failed {cfg['key']} status {status}")
        if i >= warm:
            times.append(dt)
    results[cfg['key']] = times
json.dump({"times": results, "shape": list(arr.shape)}, open(out_path, "w"))
"""

BROWSER_SETUP_JS = r"""
async (cfg) => {
  const set = (id, v) => { const el = document.getElementById(id); el.value = v;
    el.dispatchEvent(new Event('change', {bubbles: true}));
    el.dispatchEvent(new Event('input', {bubbles: true})); };
  const setText = (id, text) => { const el = document.getElementById(id);
    const opt = [...el.options].find(o => o.textContent.trim() === text);
    if (!opt) throw new Error('no option ' + text + ' in ' + id);
    el.value = opt.value;
    el.dispatchEvent(new Event('change', {bubbles: true}));
    el.dispatchEvent(new Event('input', {bubbles: true})); };
  set('ashSpaceSelect', cfg.space);
  set('ashListenerTypeSelect', 'dummy');
  await new Promise(r => setTimeout(r, 150));
  set('ashDatasetSelect', 'SADIE');
  await new Promise(r => setTimeout(r, 150));
  setText('ashListenerSelect', 'KEMAR (SADIE)');
  set('ashRoomTargetSelect', 'flat');
  set('ashDriverEarSelect', 'oe');
  set('ashLoudnessSelect', 'none');
  set('ashLfExtSelect', 'resp_m');
  set('ashSampleRateSelect', '48000');
  document.getElementById('advSpatialRes').value = String(cfg.res);
  set('advCalibMethod', 'Min. Phase FIR - Enhanced');
  document.getElementById('advGeneralFirLen').value = '4096';
  document.getElementById('advZeroPhaseLfExt').checked = true;
  document.getElementById('ashHpRolloffCheck').checked = false;
  document.getElementById('ashLfAutoCheck').checked = true;
  document.getElementById('ashDirectGainSlider').value = '3';
  document.getElementById('ashDirectGainSlider').dispatchEvent(new Event('input', {bubbles: true}));
  await fetchSelectedListenerSofa();
  await fetchSelectedRoomFile();
  return { xo: document.getElementById('ashLfXoverSlider').value,
           listener: ashState.loadedListenerSofa && ashState.loadedListenerSofa.name,
           room: ashState.loadedRoomIr && ashState.loadedRoomIr.id };
}
"""

BROWSER_RUN_JS = r"""
async ([reps, warm]) => {
  const times = [];
  let frames = 0;
  for (let i = 0; i < reps + warm; i++) {
    // Cold synthesis per rep (upstream has no cross-call reuse): drop the
    // prepared-grid/room reuse so every rep rebuilds
    // the HRIR grid like generate_integrated_brir does per call.
    try { ashHost.dropReuse(); } catch (_) {}
    const t = performance.now();
    await synthesizeAsh4chBrir();
    const dt = (performance.now() - t) / 1000;
    frames = (state.brirRawChannels && state.brirRawChannels[0]) ? state.brirRawChannels[0].length : 0;
    if (i >= warm) times.push(dt);
  }
  return { times, frames };
}
"""


def run_upstream(upstream, reps, warm=2):
    py = os.path.join(upstream, "venv", "bin", "python")
    if not os.path.exists(py):
        py = sys.executable
    out = tempfile.NamedTemporaryFile(suffix=".json", delete=False)
    out.close()
    try:
        cp = subprocess.run([py, "-c", UPSTREAM_PY, upstream, out.name, str(reps), str(warm),
                             json.dumps(CONFIGS)], capture_output=True, text=True)
        if cp.returncode != 0:
            raise RuntimeError("upstream benchmark failed:\n" + cp.stderr[-2000:])
        data = json.load(open(out.name))
    finally:
        if os.path.exists(out.name):
            os.remove(out.name)
    return data["times"], data.get("shape")


def run_browser(upstream, reps, warm=2, gpu=True, env=None):
    server = subprocess.Popen(
        [sys.executable, "-m", "http.server", str(PORT), "--bind", "127.0.0.1"],
        cwd=ROOT, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    sofa_local = os.path.join(upstream, "data/external/SOFA/SADIE-KEMAR.sofa")
    results = {}
    errors = []
    try:
        time.sleep(1.0)
        with sync_playwright() as p:
            # The new headless mode has a real GPU adapter; the old shell has none.
            browser = p.chromium.launch(headless=True, channel="chromium" if gpu else None, args=[
                "--autoplay-policy=no-user-gesture-required",
                "--use-fake-device-for-media-stream",
                "--use-fake-ui-for-media-stream"])
            page = browser.new_page()
            page.on("pageerror", lambda e: errors.append(str(e)))

            def route(r):
                url = r.request.url
                if url.startswith(URL.rsplit("/index.html", 1)[0]):
                    r.continue_()
                elif url.startswith(f"https://raw.githubusercontent.com/ShanonPearce/ASH-Toolset/{UPSTREAM_COMMIT}/"):
                    rel = url.split(UPSTREAM_COMMIT + "/", 1)[1].split("?")[0]
                    local = os.path.join(upstream, rel)
                    if os.path.exists(local):
                        r.fulfill(path=local)
                    else:
                        r.abort()
                elif "sofacoustics.org/data/database/sadie/D2_48K_24bit_256tap_FIR_SOFA.sofa" in url:
                    r.fulfill(path=sofa_local)
                else:
                    r.abort()

            page.route("**/*", route)
            page.goto(URL, wait_until="domcontentloaded")
            page.wait_for_timeout(5000)
            # Second load: the service worker now isolates the page.
            page.reload(wait_until="domcontentloaded")
            page.wait_for_timeout(5000)
            if gpu:
                page.wait_for_function("typeof ashHost === 'undefined' || ashHost.gpuReady()", timeout=30000)
            if env is not None:
                env.update(page.evaluate("""() => ({ isolated: !!globalThis.crossOriginIsolated,
                    webgpu: typeof ashHost !== 'undefined' && ashHost.gpuReady() === true,
                    cores: navigator.hardwareConcurrency })"""))
                env["browser"] = "headless Chromium " + browser.version
            page.evaluate("document.querySelector('.intro-x')?.click()")
            page.wait_for_timeout(300)
            for cfg in CONFIGS:
                info = page.evaluate(BROWSER_SETUP_JS, cfg)
                res = page.evaluate(BROWSER_RUN_JS, [reps, warm])
                results[cfg["key"]] = {"times": res["times"], "frames": res["frames"], "info": info}
                print(f"browser {cfg['key']}: {res['times']}", flush=True)
            browser.close()
    finally:
        server.terminate()
    if errors:
        raise RuntimeError("pageerrors: " + str(errors[:3]))
    return results


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--upstream", default=os.path.expanduser("~/Public/ASH-Toolset"))
    ap.add_argument("--reps", type=int, default=5)
    ap.add_argument("--warm", type=int, default=2)
    ap.add_argument("--out", default=None)
    ap.add_argument("--no-gpu", action="store_true")
    args = ap.parse_args()

    up_times, shape = run_upstream(args.upstream, args.reps, args.warm)
    print("upstream:", {k: [round(x, 3) for x in v] for k, v in up_times.items()}, flush=True)
    env = {}
    br = run_browser(args.upstream, args.reps, args.warm, not args.no_gpu, env)
    out = {"configs": CONFIGS, "upstreamShape": shape,
           "upstream": {k: v for k, v in up_times.items()},
           "browser": br, "env": dict(env, reps=args.reps)}
    text = json.dumps(out, indent=2)
    print(text)
    if args.out:
        open(args.out, "w").write(text + "\n")


if __name__ == "__main__":
    main()
