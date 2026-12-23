# CPU / Memory / Latency Optimization Report

Date: 2026-12-23
Baseline commit: `3bef5c0` (clean tree). All changes below are uncommitted in the
working tree.

## Conditions

- Machine: macOS 15.8.3 (Darwin), headless Chromium via Playwright.
- Headless Chromium renders the GPU path in software, so absolute CPU/GPU
  percentages are proxies for A/B evidence only. Owner Task Manager numbers
  remain the authority for real-device CPU.
- Shared scenario unless noted: factory preset (`loadFactoryPreset()`),
  reference BRIR `BRIR_AS-043 3.0dB ... LFR-I-105Hz.wav`, template track
  `20 - 看花.flac`, 48 kHz context, Analyze tab visible, playing.
- Baseline A/B tree was produced with `git archive HEAD` into the session temp
  dir so baseline and final were measured on the same machine/day with the same
  harnesses. Earlier one-off baseline captures (e.g. 56.78% total) were noisier;
  same-day 3-run medians are used below.
- No output latency change: briq reports `latencySamples=1024` / 21.33 ms both
  before and after; the worklet/processing changes are not latency-affecting.

## Changes implemented

### 1. briq core / worklet path (`native/briq/src/lib.rs`, `js/briq-processor.js`, `js/briq-worklet.js`)

- `process(in_ptr, out_ptr, frames)` now processes directly in the output buffer
  instead of copying input into a stack `buf` and copying it back:
  - skips the copy entirely when `in_ptr == out_ptr` (worklet in-place path);
  - otherwise uses `ptr::copy` (memmove) directly into the destination.
- `Engine` owns a reusable `Scratch` buffer instead of allocating/zeroing one on
  every `process()` call.
- Routed channels already contiguous in the stereo buffer are processed in place
  (all-channel / normal single/pair routes); only out-of-range pair remapping
  uses the scratch fallback.
- Worklet processor caches the two 128-frame staging views (`slotL`/`slotR`) and
  refreshes them only if WASM memory grows; avoids per-block `subarray()`
  allocations for exact 128-frame quanta and calls the core in-place.
- `BriqNode.close()` clears `port.onmessage` after posting `close`, releasing
  the JS wrapper/listener on every DSP rebuild.

Rebuilt vendor WASM via `sh native/briq/build.sh`:
- `briq-simd.wasm`: 654,415 → 654,831 bytes (+416 B, +0.06%)
- `briq.wasm`: 271,190 → 271,632 bytes (+442 B, +0.16%)
- SHA256 sums updated and verified; `VERSION.txt` updated.

### 2. Idle AudioContext auto-suspend (`js/live-routing.js`, `js/upmix71.js`, `js/atmos-player.js`)

- Idle context suspension is now enabled by default (checkbox only opts out).
- Grace period reduced from 60 s to 15 s (`IDLE_SUSPEND_MS = 15000`).
- `isAudioRuntimeBusy()` covers live input active/wantActive, non-paused
  `<audio>` playback, Atmos playback, and the upmix multichannel source.
- Activity timestamp refreshes on play/pause/playback; explicit play/start hooks
  (`playUpmix71Mc`, `playAtmos`, live start, `<audio>` play) clear
  `autoSuspended` and resume immediately; suspended auto-suspend is reverted if
  a producer starts while `ctx.suspend()` is in flight.
- Hidden-tab visibility path uses the same busy check/default.

### 3. Meter / Live-tab DOM cleanup (`js/audio-engine.js`, `index.html`, `js/audio-controls.js`, `js/ui-tabs.js`, `js/live-routing.js`)

- Meter numeric readouts (`meterDbL/R`, `liveMeterDbL/R`, `liveInputDb`) update
  via a per-element CSS custom property (`--db`) painted by `::after` instead of
  replacing text nodes 10×/s. This avoids Tailwind CDN's MutationObserver
  rescanning the whole document on each readout update while preserving the same
  visible values and ~10 fps readout cadence.
- Scrubber UI updates only the visible tab's scrubber (`audio*` on Analyze,
  `mushra*` on MUSHRA), skips unchanged values, and resyncs immediately on tab
  switches.
- `refreshLiveControlLabels()` skips unchanged text/class writes (called once
  per second on Live tab).
- Cache-busting synced to `20261223-11` across `index.html` scoped scripts
  (30 page scripts), `sw.js` `APP_ASSET_V`, `BRIQ_ASSET_V`, `ATMOS_ASSET_V`,
  `UPMIX71_ASSET_V`; `js/briq-processor.js` is in the SW precache list and
  app-worklet URLs are versioned.

### 4. Benchmark harness

- Added `tests/briq-bench.mjs` (Node WASM kernel benchmark):
  - supports `--wasm file1,file2`, `--reps`, `--quanta`, `--out`;
  - restores a fresh 2×128 noise block before every quantum in both modes so
    in-place/separate modes see identical input (previous ad-hoc mode mutated
    input on each quantum);
  - alternates engine and mode order each repetition to cancel host drift.

## Baseline vs final results

### Whole-process CPU / memory (`tests/process-usage.py --seconds 12`, Analyze playing)

Three runs each, same day; median (range). Percentages of one core.

| metric | baseline `3bef5c0` | final | delta |
|---|---|---|---|
| renderer (incl. AudioWorklet) | 29.16% (28.01–29.76) | 27.57% (27.44–27.98) | −1.59 pt (−5.5%) |
| GPU (software compositor) | 20.63% (20.50–22.65) | 21.10% (20.97–21.18) | +0.47 pt (noise) |
| audio service | 0.40% (0.38–0.42) | 0.42% (0.40–0.51) | noise |
| total (browser+renderer+GPU+audio+net) | 50.91% (50.12–51.11) | 49.21% (49.02–49.53) | −1.70 pt (−3.3%) |
| JS heap (page-reported) | 13.4 MB (13.4–16.1) | 11.2 MB (11.2–16.1) | noisy, no regression |
| renderer RSS | 216–234 MB | 267–348 MB | headless RSS too noisy to discriminate |

### Live tab main-thread cost (Playwright CDP `Performance.getMetrics`, 4 s windows)

Playing on Live tab, same scenario, isolated A/Bs:

| configuration | TaskDuration | ScriptDuration | total CPU proxy |
|---|---|---|---|
| baseline Live | 0.49–0.61 s | 0.32–0.46 s | 49.6–50.7% |
| final Live (meter CSS var + scrubber/label guards) | 0.21–0.26 s | 0.035–0.042 s | 42.3–48.3% (GPU noise) |
| final Live with label+scrubber guards reverted (same session) | 0.38 s | 0.195–0.207 s | 47.9–48.4% |
| final Live with meter `textContent` ablation reverted | 0.49 s | 0.32 s | 49.6% |

Meter numeric text mutations (`textContent` 10×/s) triggered Tailwind CDN
MutationObserver rescans and were the dominant Live-tab script cost
(0.32–0.46 s → 0.04 s per 4 s). Analyze-tab script duration also fell
(~0.16 s → ~0.07 s per 4 s).

### Idle auto-suspend

- Baseline loaded idle page with AudioContext running: renderer ~5.5–10.3% of a
  core, GPU ~2.91%, audio service ~0.58%; manually suspending the context
  dropped renderer 10.05% → 2.56%, GPU → 0.01%, audio → 0.04%.
- Final default idle behavior: after the 15 s grace the context auto-suspends
  (`state=suspended`, `autoSuspended=true`). 10 s idle window after suspend:
  renderer 2.96%, GPU 0.0%, audio service 0.01%.
- Functional checks: playback resumes immediately (play → running/playing);
  pause + grace suspends again; replay resumes; no page errors. Auto-suspend
  skipped while live/Atmos/upmix/playback busy (covered by live regression and
  probes).

### briq engine benchmark (`tests/engine-benchmark.py --reps 9`, OfflineAudioContext 5 s stereo)

Same-day baseline tree vs final tree; medians:

| workload | baseline render ms | final render ms | delta |
|---|---|---|---|
| full chain (6 effects) | 58.6 | 57.6 | −1.7% |
| IR only, latency 1024 | 26.6 | 25.9 | −2.6% |
| IR only, latency 0 | 58.3 | 57.9 | −0.7% |
| PEQ only | 59.0 | 57.0 | −3.4% |
| node create (full / IR / IR_l0 / PEQ) | 4.1 / 4.0 / 4.0 / 4.3 | 4.3 / 3.9 / 3.8 / 3.8 | noise/slight |
| WASM binary SIMD / scalar | 654,415 B / 271,190 B | 654,831 B / 271,632 B | +0.06% / +0.16% |
| WASM memory after load (SIMD / scalar) | 6,225,920 B / 6,160,384 B | 6,225,920 B / 6,160,384 B | unchanged |
| WASM compile (SIMD / scalar) | ~0.7 ms / ~0.6 ms | ~0.7 ms / ~0.6 ms | unchanged |

Engine reports `latencySamples=1024`, `latencyMs=21.333`, `variant=SIMD` in both
trees. Note: the earlier one-off baseline capture (86.8 ms full / 173 ms PEQ)
was noisy (PEQ samples 68.5–442 ms); same-day 9-rep medians are used here.

### Raw briq kernel (`tests/briq-bench.mjs --reps 7 --quanta 2000`)

Fresh 1 KB input restored per quantum in both modes (same work as the worklet
bridge input copy); median µs/quantum:

| workload | SIMD baseline | SIMD final | Scalar baseline | Scalar final |
|---|---|---|---|---|
| full | 28.87 | 28.16 (−2.5%) | 36.27 | 35.85 (−1.2%) |
| PEQ | 6.09 | 5.98 | 6.14 | 6.03 |
| IR latency1024 | 11.27 | 11.13 | 19.09 | 18.96 |
| IR latency0 | 25.97 | 25.75 | 68.75 | 68.63 |

`separate` vs `inplace` was within measurement noise (<0.3 µs) when input is
restored identically; the gain comes from eliminating the old double staging
copy in `process()` and per-op routed-channel gather/scatter copies, not from
the worklet pointer alias alone. Full-chain real-time fraction at 48 kHz:
SIMD 1.07% → 1.05%.

### Memory / lifecycle probe

30 DSP chain rebuilds (worklet/WASM node recreation) plus play/pause, tab
switches and suspend/resume cycles, with forced GC:

- Before `BriqNode.close()` port cleanup: `JSEventListeners` grew +1 per rebuild
  (1070 → 1100 over 30 rebuilds).
- After cleanup (final): focused 30-rebuild probe `JSEventListeners` stayed flat
  at 1069, DOM nodes 26,024 → 26,018, JS heap 9.78 MB → 9.54–9.65 MB (flat after
  GC).
- Extended multi-batch cycle probe showed no linear JS heap growth after warmup
  (GC-collected values fluctuated ~9–12 MB with noise), DOM nodes flat (~26.1k);
  listeners flat after the worklet close fix.

## Rejected attempts (one-change-at-a-time log)

- Meter bar transform quantization (0.5 / 1 / 2% steps): no measurable gain
  under corrected route-patch probe (~49–50.5 vs baseline ~49.1–49.7 total
  proxy). Reverted/rejected.
- `IrOp` pre-delay modulo micro-optimization: no gain; original modulo logic
  restored.
- `will-change` / `backface-visibility` on meter bars: no gain or worse.
- Removing `backdrop-filter` from panels: in headless software compositor it
  shifted cost GPU → renderer and would alter visuals; rejected.
- `backdrop-filter` pseudo-element experiment: no GPU gain + visual diff.
- CSSOM stylesheet rule for bar transforms: large RecalcStyleDuration increase,
  no gain.
- Text-node `nodeValue` instead of `textContent`: no gain.
- Canvas own-layer / wrapper containment CSS: no gain; hiding canvas was worse.
- `renderCanvas` no-op / live FFT off: no clear GPU gain (headless compositor
  noise) and reduces functionality; left unchanged.
- Meter FPS 30 → 10/15: reduced proxy (e.g. 54.2% → 47.6% at 10 fps) but changes
  visual update cadence; not adopted as default (existing user-selectable power
  saver still offers 10 fps).
- Earlier briq rejected ideas remain in `native/briq/BENCHMARK.md`: deeper 8192
  FFT ladder, 4-deep pipelined PEQ.
- Note: `probe-meter-styles.py`/`probe-meter-styles2.py` results were invalid
  (`CSSStyleDeclaration.prototype` transform descriptor undefined, setter
  threw); only the corrected `probe-meter-quant.py` result is used above.

## Validation (final tree)

- `for f in js/*.js; do node --check "$f"; done`: pass.
- `node tests/briq.mjs`: 44 pass, 0 fail (gate rel ≤ −80 dB, maxAbs ≤ 1e-6);
  `node tests/briq.mjs --scalar`: 44 pass, 0 fail.
- `python3 tests/worklet-equivalence.py`: PASS (residual −127.5 dB, latency
  1024, quantum512 PASS, mushraRender PASS, LUFS delta −0.000).
- `python3 tests/worklet-param-patch.py`: PASS (volume tail rel −inf).
- `python3 tests/equivalence.py`: PASS (`maxAbsDiff=0`, 64 nodes).
- `python3 tests/live-regression.py`: 40/41 pass; the only failure is the
  pre-existing hardcoded tab-order expectation `analyze,live,mushra` vs the
  actual `analyze,live,mushra,atmos` (Atmos tab added after the test).
- Browser probes: zero `pageerror`s across idle, live, Analyze, MUSHRA/Atmos tab
  cycles, playback, auto-suspend/resume, and 30 DSP rebuilds; Analyze/Live meter
  screenshots visually checked with CSS-variable readouts.
- Version/cache sync verified: all 30 page `<script>` tags `?v=20261223-11`,
  `APP_ASSET_V` and asset version constants `20261223-11`; all page scripts
  present in `PRECACHE_PATHS` including `js/briq-processor.js`.
- `vendor/briq/SHA256SUMS.txt`: `briq.wasm` and `briq-simd.wasm` both verify OK.
- No commit or push was made.
