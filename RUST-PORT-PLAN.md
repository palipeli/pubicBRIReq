# More Rust: JS → WASM port plan (research, no code changed yet)

## Status 2026-12-22 (implementation)

- **Done — P0 + worker half of P1:** ash-core additive exports
  `eval_biquad_grid_db{,_freqs}`, `eval_tilt_grid_db`, `eval_crossfeed_grid_db`,
  `analyze_spectra_windowed`, `brir_telemetry`, `prepare_ir`
  (`native/ash-core/src/analyzer.rs`, flat single-buffer prep with decay-gain
  recurrence). Wired into `js/calculation-engine.js` (shared accumulate
  helpers), `js/dsp-utilities.js` (tilt/crossfeed), `js/brir-fft-and-parsers.js`
  (spectra + prep, JS bootstrap fallback retained), worker `analyzeBrir`
  (`js/ash-worker.js`; JS telemetry deleted), `js/peq-workbench.js`,
  `js/main-corrections.js`, `js/mushra-loudness-and-generation.js`
  (metrics). Main instance now retained from boot (`js/export-handlers.js`).
  Gates: `tests/ash-core.mjs` scalar+SIMD (new kernels vs JS oracles,
  −151…−348 dB), `tests/ash-wasm.py`, `tests/equivalence.py` at
  `--max-diff 0` PASS, in-page JS-vs-WASM spectra −142 dB / prep −149 dB.
  Headless timings (64k×4ch, synthetic): spectra+prep 9.8 ms WASM vs
  25.2 ms JS; `prepareBrirEffeTune` alone 2.26 ms vs 5.79 ms.
- **Done — P0b:** guarded `wasm-opt -O3` in all three `build.sh`
  (SIMD + bulk-memory/sign-ext/nontrapping flags). Sizes: ash-core
  623→550 KB / 1202→1124 KB, briq 302→271 / 688→654 KB, upmix71
  250→228 / 631→606 / 627→602 KB. `tests/briq.mjs`, `upmix71-core.mjs`,
  `upmix71-ab.mjs`, `worklet-equivalence.py` (−127.5 dB) all pass.
- **Done — rename:** all `js/NN-*.js` → unnumbered names (load order
  unchanged); script tags, `sw.js` precache, worker `importScripts`/spawn
  URL, tests and docs updated; cache-buster bumped to `20261222-3`.
  `tests/live-regression.py` 41/41 (two status-text reads hardened to poll;
  pre-existing race also fails on HEAD, verified in a clean worktree).
- **Done — worker `importScripts` removed (§2.8):** `js/ash-worker.js` now
  imports no page scripts; grid constants are local, and
  `kaiser_lowpass` / `butterworth_sos` / `bs1770_coeffs` are ash-core
  exports (`native/ash-core/src/analyzer.rs`, gated in
  `tests/ash-core.mjs` at −283…−316 dB). `tests/ash-wasm.py` all gates pass.
- **Done — upmix path spectra through ash-core (§2.6, first piece):**
  `computeUpmix71PathSpectra` batches 4 paths per `analyze_spectra_windowed`
  call (`js/upmix71.js` `upmix71WasmSpectra4`, JS radix-2 fallback kept).
  Measured 16×8192-tap paths: **42.2 ms JS → 14.1 ms WASM (3×)**, matching
  at −138…−146 dB per path; `tests/upmix71-wasm.py` PASS.
- **Remaining (not implemented):** rest of the upmix prep (collapsed render
  bake, tail decorrelation, direct-window attenuation, peak estimator) in
  Rust (§2.6; measured 0.6–1.7 ms each at 8192 taps, more at 26k), MUSHRA
  LUFS-copy elimination (§2.4), P2 corrections-optimizer port + WAV codec.
  The undo-poll item (§2.9) turned out already hash-guarded
  (`saveSettingsNow` skips unchanged writes); no Rust needed there.
  `recalculateAll` empty-preset timing is canvas-bound (~0.55 ms both paths
  headless); biquad-kernel benefit needs a loaded preset to measure.

- **Done — 2026-12-24 mega-round (near-total port):**
  - ash-core kernels: full RBJ design (`design_biquad`, all types),
    `first_order_shelf`/`eval_first_order_db`, `eval_biquad_complex_freqs`,
    `pchip_eval_batch`, `fit_optimize` (whole descent), `fit_refit`
    (cached-curve descent), synthesis tail (`df_average`, `df_invert`,
    `crop_abs_normalize`, `scale_f64_inplace`, `div_f64_inplace`,
    `scale_to_f32`, `fade_delay_inplace`), `npy_info`/`npy_decode`.
    Oracles in `tests/ash-core.mjs` (~1e-15; descent bands bit-identical).
  - **Separate `app-core` binary** (`native/app-core`, ABI 1, `base64`
    crate + std SipHash): `hash128` (undo poll), `shelf_bias`/`bell_bias`,
    `should_auto_suspend` (default-on), `wedge_decide` (live recovery
    classification; JS keeps state/timers/calls), `b64url_encode/decode`.
    Gate: `tests/app-core.mjs` (46,080-case wedge truth table etc.).
  - **briq program compiler in Rust** (`compile_program`, serde_json +
    `float_roundtrip` for correctly-rounded f64): byte-identical vs the
    former JS compiler (`tests/briq-compiler.mjs`, golden + synthetic,
    scalar+SIMD). `js/briq-program.js` deleted; `tests/briq.mjs` compiles
    via the core. briq binary +~39 KB (serde_json) vs −8 KB JS.
  - upmix71 `routing`/`speaker_gain_lin` exports (144-config oracle,
    bit-exact; `tests/upmix71-routing.mjs`).
  - JS deletions: `js/dsp-utilities.js` (delegates moved to pool file),
    `js/briq-program.js`, toolset JS kernels (resample/SOS/Kaiser/convolve
    plans/NPY parse — main thread now mandatory-WASM like workers).
    32 → 30 JS files. Boot gate: `load` handler + undo restore await
    ash-core/app-core before first `recalculateAll`.
  - Deferred (documented): B5 full `analyze_chain` port (recalc is
    ~1 ms/edit after per-band WASM delegation; marshaling risk vs the
    bit-identical mirror gate outweighs gain), deletion of remaining
    sync bootstrap fallbacks in `brir-fft-and-parsers.js` (radix-2/spectra/
    IR-prep JS serves sync callers; boot gate covers practice), Phase E
    OffscreenCanvas worker (optional, on evidence only).
- **Done — WAV codec in ash-core (2026-12-24):** `wav_info`/`wav_decode`/
  `wav_encode_4ch`/`wav_format_code` replace the JS per-sample WAV parse
  (`js/brir-fft-and-parsers.js`, now an async wrapper + 4ch mapping) and
  both JS encoders (`js/ash-synthesis.js`, `js/preset-library.js`), with
  byte-identical encode output (incl. PCM24 ToInt32 wrap) and identical
  error messages. Gate: `tests/ash-wav.mjs` (synthetic formats u8/i16/i24/
  i32/f32/f64/extensible/junk/truncated/unsupported + real AS-043 BRIR,
  scalar+SIMD); parse 11x, encode 3x at reference size. `parseWavBuffer`
  and encoders are now async (all call sites were already async flows);
  no JS decode fallback (ash-core mandatory, disk-cached).
- **Done — 2026-12-24 round (idle/live focus):** briq convolver + PEQ/tilt
  biquad silence fast paths (silent 5 s render 59.6→~19 ms full, 26.2→10 ms
  IR-only; signal renders unchanged; `silence_gap_preserves_response` unit
  tests both engines, golden suites at -127 dB). upmix71 prep exports
  (`collapsed_render`, `blend_neighbor_pair`, `calib_trims`,
  `prep_direct_attenuation`, `prep_tail_decorrelate`, `prep_symmetrize`,
  `alloc_bytes` pair — additive ABI 5): in-page prep 3.4x faster and
  bit-identical, collapsed 1.5-3.7x; gated by `tests/upmix71-prep.mjs`
  (all variants, most cases bit-identical). upmix71 convolver silence skip
  (routed-silence counter minus max delay): silent quantum 59->4.3 us worst
  case. ash-core `fit_eval_bands` (RBJ design + optimizer evaluation in one
  call, JS accumulation order preserved): oracle in `tests/ash-core.mjs`
  (~1e-15), AutoEQ warm run 23->16 ms. MUSHRA: dead `cachedBuffer`
  retention + gain bake removed (~66 MB/stimulus RAM; audition gain now
  applied live in both engines — briq path previously dropped the LUFS
  match gain, fixed via `opts.matchGainDb`). WAV BRIR residency now f32
  (half RAM, bit-identical through `tests/equivalence.py`). Dead
  `upmix71ResampleMono` deleted; upmix prep resample uses ash-core
  `resample_poly`. Undo poll is hash-first (clone only on change).
  Cache-buster `20261224-1`. Rejected after measuring: briq chain-level
  quiescence (~0.15 pt), grow-only scratch slots for large pool buffers
  (pins high-water RAM), main-thread LUFS (worker transient heap beats
  pinned main-heap arena), browser-SRC IR resampling parity kept.
- **Done — 2026-12-24 round 2 (idle memory first, aggressive slimming):**
  measured with new `tests/perf-idle.py` (10 s windows, headless):
  idle-visible main-thread 0.51% -> 0.08% of one core, live-silent
  8.6% -> 1.6%, load heap 9.7 -> 2.6 MB, workers at load 2 -> 0,
  navigation 616 -> 184 ms. Changes: no worker spawn / EQ prefetch /
  upmix estimator core at load (intent-triggered); undo poll is a
  version-counter fast path (1 s tick, stringify only on change + 5 s
  safety hash); header chips event-driven (was 700 ms interval);
  both meter loops are timeout chains at meter cadence (was display-rate
  rAF) with cached DOM writes; graph static layer (bg/zones/grid)
  cached per (size, theme, ranges) and blitted; live label refresh
  value-cached. Worklet processors: full-quantum copy fast case (no
  per-quantum `subarray` allocation on the realtime thread).
  **SIMD-only WASM:** scalar binaries deleted (ash-core 586 KB, briq
  331 KB, upmix71 245 KB); loaders hard-require simd128 with a clear
  error; build scripts stop producing them; tests updated (note:
  `tests/briq-compiler.mjs` was already broken post-port — it required
  the deleted JS compiler — rewritten as a deterministic-compile gate).
  **JS fallback kernels deleted** (ash-core mandatory, boot gate
  retained): radix-2 FFT + log-grid mapping, JS spectra/telemetry,
  JS IR-prep + helpers, dead `convolveFft`/`computeRadix2IFFT`, JS
  octave-smoothing kernel (pre-boot recalcs get an unsmoothed copy),
  upmix peak/path-spectra JS FFT fallbacks (warm + retry / worst-case).
  **Static Tailwind:** Play CDN replaced by `css/tailwind.css`
  (37 KB minified, `css/build.sh`, scans `index.html` + `js/*.js`);
  `tests/tailwind-coverage.py` gates DOM class coverage (505 tokens,
  0 missing). Side fix: invalid `/18`/`/22` opacity modifiers (never
  generated by TW v3) became `/[0.18]`/`/[0.22]`. Cache-buster
  `20261224-5`. Rejected after measuring: briq param-name table
  (`setParam` median already 0.3 ms) and full `analyze_chain` Rust
  batch (recalc 1.4 ms excl. canvas; marshaling risk > gain); lazy
  panel-script deferral (heap already 2.6 MB; global-scope breakage
  risk across 27 classic scripts). Mirror branch **kept** pending an
  explicit owner decision (it is the no-worklet fallback; retiring it
  makes briq mandatory). All gates pass: node suites, `equivalence.py`
  bit-identical, `worklet-equivalence.py` -127.5 dB, `live-regression`
  41/41, `ash-wasm.py`, coverage gate. **Post-round-2 fix (same day):**
  synthesis `release()` dropped the main instance, which broke every
  synchronous mandatory-WASM path after generation (recalc threw,
  `prepareBrirEffeTune` threw → mirror-branch rebuilds with no IR).
  The instance is now retained for the page lifetime (workers still
  tear down; async IR-prep callers also `await initAshMainCore()` as a
  boot-race guard). Heap snapshot (2026-12-24) also showed room
  sectors/fourCh resident as Float64 (~0.44 MB × 22) though synthesis
  casts them to Float32 immediately — `extract()` now stores Float32
  (halves that residency; synthesis goldens unchanged). Cache-buster
  `20261224-8` (final bump also covers: lazy upmix-estimator warm on panel
  intent, `wmY` layout cache in graph draw, array fast path in
  `diffBriqChainParams`, full-quantum worklet input copy). Re-validated at
  `20261224-8`: `node --check`, app-core/briq-compiler/briq/upmix71/ash-wav/
  ash-core node gates, ash-wasm.py, equivalence.py (bit-identical),
  worklet-equivalence.py (-127.5 dB), live-regression 41/41, tailwind
  coverage 505 tokens / 0 missing, perf-idle load heap 2.7 MB, 0 workers,
  0.10% idle CPU, zero pageerrors.
- **Done — 2026-12-24 round 3 (live/idle CPU, `wide` crate for SIMD):**
  `native/briq` now uses the `wide` crate (1.8, default-features off) for
  the zero-latency FIR head: `fir_dot` is `f32x4` with four independent
  accumulators (same 128 taps, same output latency, no onset change).
  Golden 44/44 pass (same max-abs numbers; summation order only, gate
  -80 dB). Node 5 s render: `ir_lt0` 52.4 -> 48.2 ms (~8%); engine
  benchmark `ir_l0` 58.6 -> 53.5 ms (~9%); `ir`/`full` unchanged within
  noise. PEQ stereo `f64x2` via `wide` was measured (Node `peq_15pk`
  11.4 -> 11.6 ms, engine `peq` 58.4 -> 58.9 ms) and reverted; no gain
  from lane packing on the channel-major layout. Existing DSP crates are
  rustfft/realfft (kept); no custom replacement library added.
  JS live/idle: live-input dBFS meter now runs from the main audio meter
  timer chain (one wake-up per frame instead of two 30 fps timeout
  chains); meter bars use `will-change: transform` (compositor layer, no
  per-frame gradient repaint); upmix status DOM writes are value-cached
  and the 2 s upmix interval skips cold idle. perf-idle (10 s): live
  timeout ticks 592 -> 298, live heap 2.8 -> 3.1 MB, idle-visible
  0.08 -> 0.055% core, idle heap 7.2 -> 2.7 MB (heap and headless CPU
  vary run to run). Trace proxy (5 s live): raster worker 317 -> 57 ms;
  single-run whole-process proxy renderer 6.2 -> 3.2% core, GPU 5.2 ->
  4.0%. Audio chain/source connection order unchanged (no lazy start, no
  first-ms cut); live-regression 41/41, equivalence bit-identical,
  worklet -127.5 dB, tailwind 505/0 missing, ash-wasm pass. Cache-buster
  `20261224-10`. Real-device CPU still needs owner Task Manager numbers.
- **2026-12-24 round 4 (owner decisions + iteration 1):** owner chose
  briq mandatory (mirror retirement queued as its own gated iteration —
  `live-regression`'s forced-fallback case must be reworked with it),
  full-Rust-UI spike after measured wins, plain static hosting (no
  COOP/COEP ⇒ no threads/SAB). Baseline re-measured on the then-current
  tree (headless medians): idle-visible 0.25% core, live-silent task
  1.94% / script 0.59% (295 meter ticks/10 s), heap 2.6–2.9 MB, 0 workers;
  playing-on-Analyze FFT-on script 0.95%. First-ms audit: `BriqNode.create`
  awaits processor `ready` before connect, so the processor passthrough
  branch is unreachable in normal wiring. Iteration 1: precomputed
  `logFreqGrid` x-coordinates in `js/graph-rendering.js` (was a `Math.log10`
  per point per polyline pass; values identical ⇒ canvas pixels
  bit-identical, FNV-verified vs baseline snapshot). New harness
  `tests/perf-playing.py` (--root A/B). Playing-FFT script 0.95% → 0.89%
  median (fftOff control unchanged) — real but <1 pt, kept as prerequisite
  for the curves-layer cache iteration. live-regression 41/41, zero
  pageerrors. Cache-buster `20261224-11`. Owner Task Manager numbers
  requested for this iteration before iteration 2 (curves cache + tap
  gating).
  **Owner TM + traces (2026-12-24, real device, DPR 1.8):** TM shows Tab
  252 MB footprint / CPU 15.5 — iteration 1 invisible at that scale, as
  expected. DevTools traces in `test_suite/` (reload 5.5 s; after-reload
  48.8 s steady playing) reconcile: GPU process 9.8% of a core busy,
  renderer main 4.3%, AudioWorklet 2.6% (wasm self ≈0.8% — DSP core is
  not the cost), browser 2.8% ⇒ ≈16.6% ≈ TM. Main-thread CPU profile:
  native `(program)` 1.7%, `getBoundingClientRect` 0.61% self (forced
  layout per `renderCanvas`), GC 0.39%; reload heap settles <1 MB used.
  Heap snapshot self-total 57 MB: `JSArrayBufferData` 27.6 MB — ash-main
  wasm memory high-water 8.7 MB retained for page lifetime (by design,
  round-2 fix), `ashState.loadedListenerSofa.irFlat` 5.6 MB (reloadable
  from IDB, release exists at `js/ash-toolset.js:228` but not applied at
  snapshot time), app-core memory 1.1 MB; detached DOM ≈0; a 3.5 MB
  extension script (`bootstrap-autofill-overlay.js`) contaminates the
  traces and is not app cost. 252 MB TM footprint is mostly V8 reserved
  arenas + wasm grow-only memory measured under DevTools recording.
  Iteration 2 targets, in order: cache wrapper rect (ResizeObserver)
  + move axis labels/watermark into the static-layer cache, curves-layer
  cache for FFT frames, FFT/meter tap gating. Worklet quanta during
  steady playback: mean 136 µs / p99 477 µs per RunTask (incl. host
  overhead), no onset anomaly outside the one-time reload init spike.
  Iteration 2 done (same day): wrapper-size ResizeObserver cache
  (border-box; `contentRect` was 2 px short — caught by pixel diff),
  axis labels moved into the static-layer snapshot, watermark
  `measureText` cached, curves-layer cache (identity+flags keyed)
  engaged **only** during live-FFT animation (blitted AA edges differ
  ≤4 LSB — static frames draw live and are pixel-identical, verified
  0 differing px), FFT tap gated on the live-FFT curve flag, meter taps
  gated on playing state (re-synced before the first read in the meter
  tick; passive taps, audio path untouched). Playing-FFT script
  0.95% → 0.64% median (fftOff control unchanged ⇒ graph redraw JS
  ≈eliminated; GPU stroke raster is the real-device share headless
  cannot see). Gates: live-regression 42/42 (meter-tap expectations
  updated to paused-gated semantics), equivalence bit-identical (node
  delta 66→64 = the two gated meter analysers), tailwind 505/0.
  `irFlat` release deferred: already applied post-synthesis/upmix;
  snapshot residency is pre-generation. Cache-buster `20261224-12`.
  Owner re-measure (traces 13:21–13:23, same protocol): TM CPU
  15.5 → 4.5 in the first re-check screenshot; steady-trace thread busy
  GPU 9.8% → 6.5%, main 4.3% → 2.8%, worklet unchanged 2.6% (quanta
  mean 136 µs / p99 488 µs — audio path untouched ✓),
  `getBoundingClientRect` gone from the profile top (was 0.61%),
  new top main self: native `(program)` 1.2%, GC 0.25%, `set font`
  0.18% (watermark per-frame font set — next micro-target). Heap
  snapshot self-total 57.4 → 59.2 MB (ArrayBufferData identical
  27.61 MB; +9.4 MB curves-cache backing at DPR 1.8, 2041×1148).
  Later TM screenshots fluctuate (301 MB/4.5 → 455 MB/10.5, "spikes
  sometimes"): the 63 s steady trace contains **no** main-thread task
  >20 ms after recording start and ends at 649 KB heap used, so spikes
  are transient (interactions/GC/GPU bursts) and footprint growth is
  V8 reserved arenas + recording buffers, not retained objects —
  heapprofile shows allocation bursts (undo clones, CSV parse,
  bytecode compile) that expand reserved heap. Clean TM baseline
  requires DevTools closed; requested from owner.
  Iteration 3 (same day, owner "do it" + memory): **briq mandatory** —
  `buildDspBranch` + `prepareBrirConvolverBuffers` deleted (~21 KB JS),
  `tryBuildWorkletBranch`/`renderBriqOffline` throw instead of mirror
  fallback; rebuild failure keeps the previous branch (no cut) and sets
  `engineInfo.kind="error"`. APO overlay compiled into the briq chain
  (preamp Volume + both/L/R chunked 15-band PEQs, mirror skip semantics;
  skipApo in upmix mode where the upmix post chain owns it) — numeric
  oracle vs baseline-snapshot mirror: **−121.4 dB** (synthetic overlay,
  24 filters incl. >15 chunking + skipped 0 dB band). Null preset = flat
  empty chain (caught by upmix71-wasm: fresh-page silence). Tests:
  live-regression 43/43 (mandatory-error cases; bogus stage must sit in
  an on-section), equivalence.py repointed to briq offline vs frozen
  mirror baseline (**−124.4 dB**, gate −100; nodes 66→2),
  worklet-equivalence.py + effetune-mirror-check.py deleted (mirror
  subjects gone), upmix71-wasm probe updated for paused tap gating,
  engine-benchmark wraps the throw. AGENTS.md invariant 2 rewritten to
  briq-mandatory. Memory: curves-cache backing released when FFT
  animation ends (~9 MB at DPR 1.8); watermark font-assignment caching
  was tried and reverted (outer save/restore reverts it — pixel-diff
  caught the default-font watermark; measureText cache kept).
  Whole-process playing A/B (headless): candidate 38.9% vs baseline
  50.2% of one core (renderer 6.8 vs 12.0, GPU 31.6 vs 37.6);
  idle-visible 0.10% task, live-silent 1.53%/0.44%. Cache-buster
  `20261224-14`.
  Owner round-3 captures (13:50–13:52): TM screenshot 332 MB / CPU 14.8
  ("not better") vs steady 66 s trace GPU busy 9.8% → **3.2%**, main
  4.3% → 2.5%, worklet wasm self 0.54% of a core, **zero** main tasks
  >20 ms, GC total 0.10 s. Heap snapshot self 60.8 MB (57.4 → 59.2 →
  60.8 across the day; largest buffers identical: ash-main 8.69 MB,
  irFlat 5.55 MB, app-core 1.12 MB). Reload-burst profile is mostly
  native `(program)`/layout + the autofill extension (~2%), app JS
  functions negligible. TM values across screenshots (252 MB/15.5 →
  301/4.5 → 455/10.5 → 332/14.8) track capture timing (reload bursts,
  interaction/GC transients, successive DevTools recordings inflating
  reserved pools), not steady-state regression. Remaining steady items
  are all ≤0.2%: `set font` 0.14%, `getFloatFrequencyData` 0.11%,
  meter `setTimeout` chain 0.17%. Clean no-DevTools TM median still
  requested from owner to close the footprint question.

Date: 2026-12-22. Method: full-codebase audit of `js/` (all page scripts), `index.html`,
`sw.js`, `native/{ash-core,briq,upmix71}`, `vendor/`, `tests/`, and the two
`BENCHMARK.md` files. Every claim below cites file:line. Impact numbers are
**not** invented — Phase 0 exists to measure them under the conditions-card
rules in `AGENTS.md`.

## 1. Baseline: realtime DSP is already Rust (and already cheap)

| Core | ABI / exports | Binary (SIMD) | Measured (headless proxy) |
|---|---|---|---|
| `native/briq` → `vendor/briq` | ABI 1, ~19 exports | 671 KB | realtime thread **40 µs mean / 81 µs p99 per 5.33 ms quantum ≈ 0.75 % of one core**; full-chain render 59 ms vs 57 ms reference; node create 4.5 ms vs 47 ms (`native/briq/BENCHMARK.md`) |
| `native/upmix71` → `vendor/upmix71` | ABI 5, 13 exports | 616 KB | 4.4–10.1× vs old hand-rolled core; instantiate memory **0.31 MB** vs 17.25 MB fixed statics (`native/upmix71/BENCHMARK.md`) |
| `native/ash-core` → `vendor/ash-core` | ABI 2, 56 exports (`native/ash-core/src/lib.rs`) | 1.1 MB | mandatory in workers + generation stages, no JS fallback (`js/ash-worker.js` header, `AGENTS.md` invariant 1); gate ≤ −80 dB rel. RMS vs golden |

All three already use: `rustfft` 6.4 + `realfft` 3.5 with the `wasm_simd`
feature, fat LTO, `codegen-units=1`, `panic=abort`, `strip=true`
(`native/*/Cargo.toml`), SIMD128 variants selected by a JS `WebAssembly.validate`
probe, hand-written `v128` kernels gated on
`#[cfg(all(target_arch = "wasm32", target_feature = "simd128"))]` (e.g. briq
`fir_dot`, `native/briq/src/convolver.rs:404`; ash-core `f32x4` power→dB,
`native/ash-core/src/dsp.rs:497`+; pruned-FFT twiddle prep, `fft.rs:98`), and a
plain `extern "C"` surface over linear memory with **zero-copy slice borrowing**
(`native/ash-core/src/lib.rs:1-11`). Only two crates are depended on
(`rustfft`, `realfft`); there is no threading, no bindgen, no custom allocator.

**Conclusion: the remaining JS cost is not realtime audio. It is
(a) the synchronous analyzer/graph math on the main thread,
(b) one-shot preparation/analysis passes over multi-MB buffers, and
(c) per-worker / per-call overhead in glue code.** That is where the porting
payoff is.

## 2. Inventory: still pure JS, with hot spots

### 2.1 Analyzer chain (`js/dsp-utilities.js`, `js/calculation-engine.js`) — only octave smoothing is WASM

- `applyOctaveSmoothingWasm` (`js/ash-worker-pool.js:240`) is the *only* delegated piece
  (`js/calculation-engine.js:6-12`); everything else in `recalculateAll()` (`js/calculation-engine.js:95`, ~70 call
  sites across the UI, runs synchronously on every edit/drag) is JS
  `Float64Array` loops over the 1024-point grid (`GRID_SIZE`, `js/targets-and-state.js:198`):
  RBJ biquad magnitude evaluation per band per channel (`js/calculation-engine.js:323-325`,
  `:396-398`, `:428-430`), 7-stage first-order tilt cascade
  (`evalTiltEqGridDb`, `js/dsp-utilities.js:251`), crossfeed power sum (`js/dsp-utilities.js:280`),
  PCHIP headphone interpolation (`createLogPchipInterpolator`, `js/dsp-utilities.js`), plus
  ~20 fresh `Float64Array(1024)` allocations per call.
- The tilt/crossfeed/biquad evaluators are duplicated in `js/peq-workbench.js:692`
  (`evalSingleBandResponseGrid`, with per-point `Math.cos/sin/log10`),
  `js/main-corrections.js` (corrections optimizer, see §2.5), `js/mushra-loudness-and-generation.js:330`
  (`analyzePresetMetrics`), and `js/upmix71.js` — four JS copies of the same math.

### 2.2 BRIR spectra, telemetry, EffeTune IR preparation (`js/brir-fft-and-parsers.js`) — hand-rolled FFT in JS

- `computeRadix2FFT` (`js/brir-fft-and-parsers.js:12`) is a textbook scalar Cooley–Tukey in JS
  `Float64Array`. Used by `computeBrirSpectraData` (`js/brir-fft-and-parsers.js:273`): 4 channels ×
  `nFft = max(2L, 65536)` FFTs + `mapComplexFftToLogGrid` on every BRIR
  load/preset change. The worker path already delegates spectra to ash-core
  `analyze_spectra` (`js/ash-worker.js:629`) — but **telemetry stays JS**
  (`ashWTelemetry`, `js/ash-worker.js:184`: peak/ITD, C50, RT60 decay scan, 1 kHz
  energies, all O(L) JS loops), and the main-thread path (`js/brir-fft-and-parsers.js:397`) is
  fully JS.
- `prepareBrirEffeTune` (`js/brir-fft-and-parsers.js:538`, the upstream-mirroring IR prep) is JS
  and runs on **every** playback/MUSHRA/IR-prep path (`js/audio-engine.js:281`,
  `js/briq-worklet.js:201`, `js/brir-fft-and-parsers.js:298`, `js/ash-worker.js:641`): leading-silence energies, RT60
  estimate, decay shape, then **five separate passes** over 4 channels
  (slice-copy → fade-in → gain → decay-gain → trim → final gain), each
  materializing new `Float64Array`s (`js/brir-fft-and-parsers.js:599` `Float64Array.from(subarray)`).
  It is also re-run through `applyAuditoryWindow` (`js/brir-fft-and-parsers.js:56`, another copy)
  in both convolver prep (`js/audio-engine.js`) and briq IR build (`js/briq-worklet.js`), followed by
  element-by-element `Float64 → Float32` copy loops (`js/audio-engine.js` `buildMonoBuffer`)
  and, when rates differ, per-channel `OfflineAudioContext` resampling
  (`js/audio-engine.js`, `js/briq-worklet.js:232`, `js/upmix71.js:824` — three copies of this pattern).

### 2.3 ASH synthesis main thread (`js/ash-synthesis.js`) and helpers (`js/ash-toolset.js`)

Generation kernels are mandatory ash-core in workers, but the main thread
still runs JS loops between worker stages (`js/ash-synthesis.js`): grid scaling
(`:190-193`), fade/delay application (`:226`, `:245`), LF-band magnitude
division (`:333-338`, `:378`), sub-BRIR fade multiply (`:356-359`), crop-peak
scan (`:387-388`), export scaling (`:551` area), plus two JS fallbacks that
contradict the "no JS fallback in generation" invariant: `convolveFftPlanned`
(`js/ash-toolset.js:1229`, called at `js/ash-synthesis.js:473,486` when the main-thread core is absent)
uses the same JS `computeRadix2FFT`; room-sector resampling on the main
thread uses JS `resamplePolyAsh` (`js/ash-synthesis.js:240,250,267`; `js/ash-toolset.js:1673`, a
sample-by-sample polyphase loop). SOS design/filter/filtfilt JS originals
(`js/ash-toolset.js:1294,1338,1381`) remain as the fallback behind `sosFilterMainWasm`
and for design inside workers (`js/ash-worker.js:387,613`); Kaiser/Bessel tap design
(`js/ash-toolset.js:1637`) is implemented **three times** with three caches
(`js/ash-toolset.js:1673`, `js/ash-worker.js:54`, `js/ash-worker-pool.js:215`).

### 2.4 MUSHRA (`js/mushra-loudness-and-generation.js`, `js/mushra-audition.js`, `js/briq-worklet.js`)

- Rendering is briq-offline (`renderBriqOffline`, `js/briq-worklet.js:484`) — good — but
  it then JS-copies the result twice: latency-trim into a fresh buffer
  (`js/briq-worklet.js` `createBuffer` + `.set(subarray)` per channel) and
  `applyGainToAudioBuffer` (`js/mushra-loudness-and-generation.js:158`, per-sample JS multiply over every
  stimulus buffer).
- LUFS is ash-core (`ex.lufs`, `native/ash-core/src/lib.rs:738`) via worker,
  but the hand-off **copies the whole track per stimulus**:
  `channels.map((ch) => ch.slice())` (`js/ash-worker-pool.js:1083`) before transfer. With
  12 stimuli × a 3-minute stereo track that is ~170 MB of copies per set.
- `analyzePresetMetrics` (`js/mushra-loudness-and-generation.js:330`) re-evaluates every band in JS with
  per-point trig/log (same duplicated evaluators as §2.1).
- `loudnessMatchMushraStimuli` already batches renders ≤256 MB batches
  (`js/mushra-loudness-and-generation.js:240`) — the copies above sit inside that loop.

### 2.5 Main-corrections optimizer (`js/main-corrections.js`)

`optimizeCoordinateDescent` (`js/main-corrections.js:169`+) re-evaluates the full band set for
every candidate (6 freq × 8 gain × 4 Q multipliers × bands × passes, each
evaluation O(bands × 129 sub-points) with `evalBiquadMagSq` + `fastLog10`).
Deterministic, side-effect-free, trivially portable; reduction order must be
preserved to stay golden-stable. Same for the second optimizer
(`refitBands`, `js/main-corrections.js:388`).

### 2.6 Virtual-surround preparation (`js/upmix71.js`) — realtime is WASM, prep is JS

The worklet core (`native/upmix71`) is already fast; everything *around* it
in `js/upmix71.js` (2573 lines) is JS Float64 work:

- `computeUpmix71PeakDbFromIr` (`js/upmix71.js:217`): two 65536-pt JS FFTs.
- `computeUpmix71PathSpectra` (`js/upmix71.js:1035`): **16 × JS FFTs** per cache miss.
- `computeCollapsedRender` (`js/upmix71.js:444`): gain/delay/LFE-LP bake over
  16 paths × taps, JS biquad loop included — runs on (debounced) param
  changes (`js/upmix71.js:1799`).
- `applyTailDecorrelationSegs` (`js/upmix71.js:413`): two seeded allpass sections +
  block-RMS envelope (`measureTailBoundary`, `js/upmix71.js:371`) per path.
- `blendNeighborPair`, `applyFront/CenterDirectAttenuationSegs`,
  `symmetrizeCenterPairInFloats`, `computeUpmix71CalibTrims`: all JS
  per-sample loops over the 16-path set.
- `upmix71ResampleMono` (`js/upmix71.js:824`): `OfflineAudioContext` per mono channel
  — ash-core `resample_poly` already does this_exact job in the worker path.

### 2.7 Parsers / writers (`js/brir-fft-and-parsers.js`, `js/ash-toolset.js`, `js/ash-synthesis.js`, `js/preset-library.js`)

- `parseWavBuffer` (`js/brir-fft-and-parsers.js:81`) deinterleaves into `Float64Array` (8 B/sample
  vs 4 B for f32) with a JS loop for 16-bit and per-sample `DataView` reads
  for float/24-bit. One-shot, but it sets the resident memory of every BRIR
  for the whole session.
- `brirWavBlobFromState` (`js/preset-library.js:31`): per-sample `DataView.setFloat32`.
- `encode4chWavBuffer` (`js/ash-synthesis.js`): JS WAV assembly after synthesis.
- `parseNpyArrayBuffer` (`js/ash-toolset.js:458`) + `npyHrirToSofaData` (`js/ash-toolset.js:485`):
  dtype conversion copies in JS. SOFA itself goes through CDN **h5wasm**
  (`js/ash-toolset.js:614`, `https://cdn.jsdelivr.net/npm/h5wasm@0.10.3`) with a full-file
  MEMFS write — see §4 for why this one stays.

### 2.8 Workers (`js/ash-worker.js`, `js/ash-worker-pool.js`) — glue cost, not kernel cost

- Each worker `importScripts` five page scripts (`js/ash-worker.js:19`: `02, 03, 14,
  16a, 16` ≈ 4,800 lines) purely for staging/design helpers (SOS/Kaiser
  design, `prepareBrirEffeTune`, auditory window, BS.1770 coeffs). Every
  spawn re-parses all of it per worker (pool cap 6, `js/ash-worker-pool.js:283`); the pool
  already mitigates with shared compiled `Module` transfer (`js/ash-worker-pool.js:343`),
  elevation partitioning, transferable buffers for most tasks, prewarm=2 and
  3 s idle teardown (`js/ash-worker-pool.js:289-314`) — the remaining waste is JS parse/heap
  per worker and the duplicated helpers in §2.3.
- Main-thread WASM wrappers allocate per call: `convolveF32MainWasm` /
  `sosFilterMainWasm` / `resampleExactMainWasm` (`js/ash-worker-pool.js:161-238`) do
  `alloc_bytes` + copy-in + copy-out per invocation, and ash-core
  `alloc_bytes` zero-fills `vec![0u64]` per allocation
  (`native/ash-core/src/lib.rs:94`). Only octave smoothing reuses scratch
  (`js/ash-worker-pool.js:255`).

### 2.9 UI/main-thread steady state (`js/calculation-engine.js`, `js/graph-rendering.js`, `js/audio-engine.js`, `js/undo-redo.js`, `js/live-routing.js`)

- `renderCanvas` (`js/graph-rendering.js:6`) redraws ~14 polylines × 1024 points + grid on
  every call; callers include the ~20 fps live-FFT meter path (`js/audio-engine.js:975`)
  and every drag event (`js/graph-interaction.js`). Curve *data* is JS-computed (§2.1); the
  drawing itself is Canvas2D.
- Undo poll (`js/undo-redo.js`): every 300 ms (1.8 s off-tab) it `structuredClone`s the
  state slices, `JSON.stringify`-hashes them (`undoSnapshotHash`), **and calls
  `saveSettingsNow()` unconditionally before the equality check**
  (`pollUndoState`). This is constant main-thread churn while idle — but it
  is *not* a Rust-shaped problem (see §4).
- Meters (`js/audio-engine.js:873`, `js/live-routing.js:949`): peak scans over 1024-sample analyser
  buffers at ≤30 fps, already tab-gated and rAF-sleeping. `AnalyserNode`'s
  FFT is browser-native C++; Rust cannot beat it from JS.
- Live routing (`js/live-routing.js`, 1583 lines) is a device/state machine, not DSP.
  The WebAudio **mirror branch** (`js/audio-engine.js:383` `buildDspBranch`, ~60 nodes for
  a full chain) remains as the analyzer-math engine and fallback by design
  (invariant 2) — its node count is the known cost when briq worklet is
  unavailable, not something to optimize in place.

## 3. Port plan (prioritized, one change at a time per AGENTS.md)

Extend **ash-core** (ABI 2 → additive exports, ABI 3) for analyzer/BRIR work
— it already has the SIMD probe, module sharing, worker session plumbing and
golden tests — and extend **upmix71** (ABI 5 → additive) for §2.6. No fourth
binary: every added binary costs fetch/compile/cache surface in `sw.js`.

### Phase 0 — Measure first (1 session, no code shipped)

Add temporary `performance.mark`s (harness in `tests/`, not shipped) for:
`recalculateAll` (idle edit, full preset), `analyzeBrirSpectraAndTelemetry`
(reference BRIR load), `prepareBrirEffeTune` (4 ch × 65536), collapsed-render
rebuild (`js/upmix71.js:1799` path), one MUSHRA loudness-match set, worker spawn-to-
ready time. Record the AGENTS.md conditions card. These numbers pick the
order below; §2 predicts 2.1/2.2/2.6 dominate.

### P0 — Analyzer + BRIR preparation in ash-core (largest CPU + memory win)

New ash-core exports (plain `extern "C"`, borrowed slices, caller-owned out):

1. `eval_chain_grid` — biquad/tilt/crossfeed magnitude over the 1024-pt grid
   with Rust-owned trig tables built once per (fs, grid) and `f32x4`
   `log10` (reuse `fast_pow_to_db_v128` pattern, `dsp.rs:497`). Replaces
   `js/dsp-utilities.js` evaluators + the `js/calculation-engine.js` stage loops; `recalculateAll` becomes:
   JS orchestrates state, Rust fills preallocated grid buffers (double-buffer
   in WASM linear memory via the existing scratch pattern, `js/ash-worker-pool.js:255`).
   Keep the JS kernels **only** as pre-load bootstrap (same contract as
   octave smoothing today, `js/calculation-engine.js:7`).
2. `brir_spectra` + `brir_telemetry` — move `computeBrirSpectraData`
   (`js/brir-fft-and-parsers.js:273`) and `ashWTelemetry` (`js/ash-worker.js:184`) in: `realfft` plans cached
   per `nFft` (65536), auditory window + log-grid mapping in Rust, one SIMD
   pass for energies/peak/C50/RT60 (the RT60 scan is a sequential cumulative
   sum — keep scalar-ordered f64 accumulation to preserve results).
3. `prepare_ir` — `prepareBrirEffeTune` (`js/brir-fft-and-parsers.js:538`) as a single in-place
   Rust pass over f32 channels in a WASM arena: slice offset, energies,
   RT60, decay/fade gains fused into **one** multiply pass (currently five),
   output f32 (halves BRIR memory vs today's `Float64Array` residency).
   Callers: `js/audio-engine.js` convolver prep, `js/briq-worklet.js` `buildBriqIr`, worker
   `analyzeBrir`. Simultaneously delete the three
   `OfflineAudioContext` resample copies (§2.2) in favour of the existing
   ash-core `resample_poly`.
4. Eagerly warm the main-thread instance at boot (`warmAshCoreModule`
   already exists, `js/ash-worker-pool.js`) so the synchronous analyzer path (§2.1) never
   waits on the lazy first-synthesis load; idle cost is one instantiate
   (~ms) + arena, instance droppable via existing `dropAshMainInstance`.

Gate: display math at ≤ −80 dB rel. RMS vs current JS goldens **with an
explicit owner decision** (invariant 1's exception covers ash-core kernels;
analyzer output also feeds main-corrections preset writes, so propose the
tighter of ≤0.01 dB max-abs on the 1024 grid). Playback `prepare_ir` output
feeds briq — gate through `tests/briq.mjs` + `worklet-equivalence.py` as today.

### P0b — Build hygiene: `wasm-opt` in all three `build.sh` (quick, low risk)

None of the build scripts post-process. Add Binaryen `wasm-opt -O3
--enable-simd` (after `cargo build`, before copy) and A/B size + the existing
benchmarks. Expected: meaningful shrink of the 591 KB–1.1 MB binaries and
fetch/compile latency; zero ABI/semantics change, gated by the same test
suites. Also try `+relaxed-simd` as an *additional* probed variant only if
`wasm-opt` proves safe — variant count is a real cost (fetch + cache), so
this is optional, not assumed.

### P1 — Upmix preparation in the upmix71 core

Move §2.6 prep into `native/upmix71` as non-realtime exports (same instance
model as briq's `load_program` staging): peak estimation (2×65536 rFFT),
16-path spectra, collapsed render (SIMD over paths; the LFE biquad is a
recurrence — scalar per path, vectorize across the 4 collapsed outputs),
tail decorrelation (allpass recurrence + envelope, vectorizable across
paths), direct-window attenuation/blend/calibration trims. Realtime
`process()` untouched. This removes the largest remaining JS Float64 loops
and the per-slider collapsed rebuild cost (`js/upmix71.js:1799`).
Gate: `tests/upmix71-core.mjs` oracle + `upmix71-ab.mjs` −100 dB gate.

### P1 — MUSHRA: kill the copies (§2.4)

- LUFS hand-off: stop `ch.slice()` per stimulus (`js/ash-worker-pool.js:1083`). Options in
  order: (a) measure LUFS in the same worker that… — simplest correct step:
  transfer the *decoded track once* at loudness-match start, keep it resident
  in one worker for the whole batch (session already supports resident
  state), render stimuli there is *not* possible (briq is a worklet), so
  (b) keep slices but slice **per batch, not per stimulus**, and reuse across
  the batch's LUFS calls; (c) evaluate `SharedArrayBuffer` only if COOP/COEP
  ever becomes available — do not block on it.
- `applyGainToAudioBuffer` + offline trim copies: fold gain into the LUFS
  worker round-trip (return gain from Rust applied via a tiny ash-core
  `gain_f32` SIMD export on transfer of the rendered buffer — or apply gain
  as the offline node's output gain before `startRendering`). Prefer the
  latter: zero extra passes.
- `analyzePresetMetrics` (`js/mushra-loudness-and-generation.js:330`): delete the 4th copy of the evaluators;
  call P0's `eval_chain_grid` at N=256.

### P1 — Ash main-thread leftovers (§2.3)

- Make `convolveF32MainWasm` mandatory in `js/ash-synthesis.js` (drop `convolveFftPlanned`
  path) and room-sector resample mandatory-WASM (drop main-thread
  `resamplePolyAsh` calls at `js/ash-synthesis.js:240-267`), per invariant 1's "no JS
  fallback in generation stages".
- Fold the remaining `js/ash-synthesis.js` scalar loops (grid scale, band-divide, fade,
  crop-peak scan, export scale) into existing session tasks
  (`scale_rows`, `compute_pairs`, `post_peak_*` already exist) — additive
  exports only where missing.
- One Kaiser design in Rust (`design_kaiser_lowpass`), cached in-core;
  delete the three JS caches (§2.3). SOS *design* (few sections, µs) may
  stay JS; SOS *filtering* is already WASM everywhere it matters.

### P2 — Corrections optimizer + WAV codec in Rust

- `js/main-corrections.js` coordinate descent → ash-core `fit_bands`: identical candidate
  order (golden-stable), SIMD `evalBiquadMagSq` over the 129-point subset,
  f64 loss accumulation. Pure compute, no DOM — ideal port. Also serves
  `streamlineMainCorrectionsToBounds`'s second optimizer.
- WAV parse/write (`js/brir-fft-and-parsers.js:81`, `js/preset-library.js:31`, `js/ash-synthesis.js` encoder):
  `parse_wav` writing f32 channels directly into the ash-core arena
  (SIMD int16/24/float dequantize), `write_wav_f32` streaming out. Eliminates
  the session-long Float64 residency (§2.7) at the source; pairs with P0.3.

### P2 — Worker spawn cost (§2.8)

After P0/P1, workers no longer need `02/03/14/16` imports for DSP staging:
`js/ash-worker.js` shrinks to loader + task switch (~250 lines), cutting per-worker JS
parse/heap (× up to 6 workers) and cold-spawn latency. Keep: shared compiled
`Module` transfer, elevation partitioning, 3 s teardown, transferable
buffers — all already correct. Add a resident **scratch arena** API to
ash-core (`reserve_scratch`/`scratch_ptr`) so `js/ash-worker-pool.js` wrappers stop
alloc/free-per-call (§2.8); keep `alloc_bytes` for compatibility.

### P3 — Optional / only if Phase-0 numbers justify

- briq param patch by name inside the core (kill JS recompile+diff in
  `js/briq-worklet.js` `setParam`/`diffBriqChainParams`): real drag-latency win only if
  profiling shows compile dominating; node create is already 4.5 ms.
- `relaxed-simd` variants (see P0b).
- Main-thread graph curve *decimation* in Rust — only if §2.9 profiling
  blames polyline building; curves are already 1024-pt grid data.

## 4. Explicitly NOT worth porting (researched, rejected)

- **Canvas/DOM/UI** (`js/pipeline-rendering.js,06,07,08,10,13,15,18,19,21`, `index.html`):
  Canvas2D and the DOM are browser-native; pushing pixels through WASM
  (`ImageData` round-trips) is slower than `ctx` calls. Fix `renderCanvas`
  cost JS-side instead: cache the static grid/background offscreen, skip
  unchanged curves, keep the existing tab-gating. PEQ workbench already has
  in-place row sync (`js/peq-workbench.js:277`) — extend that pattern, don't port it.
- **Undo poll / persistence** (`js/undo-redo.js`): the fix is a dirty-version counter
  and persisting only on change (JS, ~20 lines), not Rust — WASM can't call
  `localStorage`/IDB any faster, and hashing in Rust still needs the clone.
- **Meters & `AnalyserNode`** (`js/audio-engine.js:873`, `js/live-routing.js:949`): ~30 k sample-ops/s,
  browser-native FFT. Already optimized (rAF sleep, tab disconnect).
- **Threading (`rayon`, `wasm-bindgen-rayon`)**: requires `SharedArrayBuffer`
  ⇒ COOP/COEP cross-origin isolation, unavailable on plain static hosting;
  injecting those headers via the service worker (`sw.js`) is fragile and
  would jeopardize the disk-cache design. The worker pool already gives
  process-level parallelism. **Parked** — revisit only with custom hosting.
- **SOFA/HDF5 parsing**: h5wasm (CDN) stays; there is no credible pure-Rust
  HDF5 reader for `wasm32-unknown-unknown` (the `hdf5` crate needs the C
  library). Only `sofaNormaliseSourcePositionsAsh` (`js/ash-toolset.js:736`) is portable
  and it is O(measurements) — negligible.
- **Preset library/share links** (`js/preset-library.js`): share-link deflate can move to
  the native `CompressionStream` API if profiling ever shows it — not Rust,
  not now.
- **`sw.js`, theme, tabs, intro**: already disk-cache-first / trivial. No DSP.

## 5. Rust technique decisions

| Technique | Verdict |
|---|---|
| `rustfft`/`realfft` 6.4/3.5 + `wasm_simd` | **Keep everywhere**, incl. new P0/P1 code; cache planners per size (existing pattern in `fft.rs`). No FFT-crate churn. |
| Hand `v128` intrinsics (`f32x4`/`f64x2`) | **Keep + extend**: grid biquad eval, energies, gain/fade passes, collapsed-render sums, SOS-across-channels (DF2T lanes per channel — recurrence-safe). Existing fast `log10`/`pow10` kernels (`dsp.rs:497`) are the template. |
| `wide`, `packed_simd_2`, `std::simd` | **Reject**: duplicates intrinsics (bigger binaries), unpublished/unstable on the pinned toolchain. |
| `wasm-bindgen` | **Reject**: current plain-`extern "C"` surface is leaner (measured 0.38 MB instantiate for briq) and already shared via compiled `Module` transfer. |
| Allocator (`mimalloc`/`wee_alloc`) | **Reject for now**: unmaintained (wee) / dubious wasm32 support (mimalloc). Win comes from arena/scratch reuse (§2.8, P2) inside the cores, not the global allocator. `lto=fat, codegen-units=1, panic=abort` already set — keep. |
| `bumpalo` arena | **Optional**, only inside ash-core session if scratch-pool code gets hairy; hand-rolled `Vec` pools already fit the codebase style. |
| `wasm-opt` (Binaryen) | **Adopt in P0b**, A/B-gated per core. |
| Threads / rayon | **Parked** (§4) — COOP/COEP blocker. |

Crates to add, total: **none required**. Everything above is `rustfft` +
core intrinsics + `wasm-opt` at build time. That restraint is deliberate:
each crate is fetch/compile/cache mass in three vendor dirs.

## 6. Validation gates (per AGENTS.md, every phase)

1. `for f in js/*.js; do node --check "$f"; done` + cache-buster/`APP_ASSET_V`
   bump together (`sw.js:19`).
2. Golden suites: `tests/ash-core.mjs` (≤ −80 dB rel. RMS; LM trajectory
   reported, not gated), `tests/briq.mjs`, `tests/upmix71-core.mjs` +
   `upmix71-ab.mjs`, `tests/worklet-equivalence.py`, `tests/equivalence.py`
   (mirror stays bit-identical — P-phases must not perturb `js/calculation-engine.js`'s mirror
   semantics beyond the agreed analyzer tolerance), `tests/live-regression.py`.
3. New goldens for each ported kernel (JS-vs-Rust fixture diff) *before*
   deleting the JS original; JS originals survive one phase as bootstrap
   where the API is synchronous (P0), then are removed.
4. CPU: conditions card + Task Manager 3×60 s median A/B for any claim about
   realtime; headless timings only for the one-shot paths in Phase 0.
   One optimization per iteration; revert if < 1 pt and nodes/memory don't drop.
5. Headless-Chromium smoke (zero `pageerror`s) after each phase, per AGENTS.md.

Sequencing: **P0b → Phase 0 measurements → P0 → P1 (upmix, MUSHRA, ASH
leftovers) → P2 (optimizer, WAV, arena, worker slimming) → P3 only on evidence.**
