# AGENTS.md — working on this project

Browser app: EQ and BRIR analyzer with an integrated Effetune manager,
ASH-Toolset binaural synthesizer, and a MUSHRA studio. See `README.md` for the
user-facing description. This file is for coding agents/humans editing code.

## Standing rule from the owner

**Do not assume — research, reiterate, measure, validate.** For any claim
about upstream behaviour (ASH-Toolset synthesis, EffeTune playback kernels,
published target curves), look at the reference implementation/data first and
verify numerically or headlessly before changing code. Correct the user
respectfully if a request rests on a wrong premise.

## Owner directive 2026-12-25 — total Rust replacement (supersedes old architecture rules)

The previous "no build step / no bundler / classic scripts / one global
scope" rules are **revoked**. A build step (cargo + trunk) is required.
End state: all logic and UI in Rust/WASM; hand-written JS only as platform
boot shims (worklet `registerProcessor`, worker boot, SW registration),
**≤ 250 lines total**. Work proceeds one phase per session,
**gate-or-revert** (see Phases below). Accuracy is gated, not hand-waved.

Non-negotiable while migrating:

- **All numeric gates stay green:** `tests/briq.mjs`, `tests/equivalence.py`
  (≤ −100 dB rel RMS, never `--save-baseline`), `tests/ash-core.mjs`,
  `tests/ash-wasm.py`, `tests/live-regression.py`, upmix71 gates,
  `golden/` fixtures, `test_suite/` read-only.
- **Measure → single change → re-measure** with conditions cards (see
  Performance iteration). CPU = browser Task Manager, 3×60 s medians.
- **`extern "C"` ABI on hot paths** (measured leaner than wasm-bindgen);
  wasm-bindgen only for UI/cold paths. SIMD128 binaries remain the
  deterministic default; **no silent fallbacks anywhere** — load/task
  failures surface as errors (existing briq/ash-core policy).
- **No commits unless the owner asks.**

### Budgets (prove with numbers every phase)

| Budget | Definition for measurement |
|---|---|
| Live idle CPU ≤ 5% of one core | Browser Task Manager, 3×60 s median, live input running, conditions card recorded. Headless numbers are relative A/B only. |
| Analyzer idle heap ≤ 80 MB | `usedJSHeapSize` idle-visible via `tests/perf-idle.py` (cross-check `performance.memory` in Live details). |
| Total WASM ≤ 2.5 MB | Sum of shipped `.wasm` bytes under `vendor/` (raw, on disk). Now 7,961,710 B, of which 1,822,672 B is the recorder, loaded only while recording — over budget (ash-core 1.91 MB dominates; upmix71 774 KB, ui-core 770 KB, app-core 559 KB); size reduction (serde_json footprint, ash-core hdf5) is the main remaining budget work. Report per-binary sizes every phase. Audit script: `tests/r7-budget.py`. |
| Boot ≤ 1.5 s warm | Warm-cache load → interactive per `tests/perf-idle.py` load scenario (navigation timing). |
| Zero allocations / zero `postMessage` in steady-state live processing (isolated origin) | briq alloc-counter test (`native/briq` `alloc_guard_tests`) + processor code path audit; SAB/rayon paths only when `crossOriginIsolated` (R5). |

**Results table every phase:** gate dB per suite, CPU medians + conditions
card, heap, binary sizes, ABI inventory delta (`tests/abi-inventory.py`),
JS lines remaining.

### Phases

- **R0** — this file + scaffold `ui-core` (Leptos CSR + trunk) inside the
  existing `native/` workspace. Standalone dist; served app unchanged.
- **R1** — data assets → rkyv (catalog/presets/targets), IDB via rexie in app-core.
- **R2** — port calculation-engine (B5 `analyze_chain`), parsers,
  main-corrections, MUSHRA generation, undo-redo, exporters into the cores
  behind oracles.
- **R3** — rewrite live-routing in Rust: `AudioContext.setSinkId` +
  `onsinkchange` (Chromium), APM constraints off, `latencyHint` interactive,
  rate matching, SAB watchdog, Wake Lock, tiered meter fps, OffscreenCanvas
  graph layers; `MediaStreamTrackProcessor` worker capture behind feature
  detection with the current path as explicit fallback.
- **R4** — UI → Leptos panel by panel (PEQ first), graph → Rust worker
  renderer; delete `ui-*.js`/`theme.js`/`intro-screen.js`/`graph-*.js` as
  each port passes its gates.
- **R5** — Rust service worker + umbrella role merge (WORKSPACE-PLAN
  Phases 2–3; Phase 2 already landed as the `mybrir` shim); SAB/rayon only
  when `crossOriginIsolated`, message path otherwise.
- **R6** — `upmix71.js` → upmix71-core; `ash-webgpu.js` → web-sys WebGPU.
- **R7** — delete all remaining JS except boot shims; final budget audit.

## Port of tempora/pubicBRIReq `ui-redesign` (owner request 2026-12-26)

29 commits after `ead8f6d`, ported **to Rust** (their new JS is not copied;
new JS only as boot shims). UI: their menu layout only (left rail, drawers,
bottom player bar), with this project's colours, button edges,
transparencies and fonts; no card boxes. Stages, all done:

1. Their engine merged with this `ash-core`, briq node memory reuse, SIMD
   `cexp`.
2. Generation orchestration, worker pool and shared memory in Rust
   (`native/ash-host`); the old pipeline deleted; cross-origin isolation via
   the service worker.
3. WebGPU path in Rust (`native/ash-host/src/gpu.rs`), WASM fallback.
4. One-screen menu layout: static markup in `index.html`, behaviour in
   ui-core `layout.rs` and `room_drawer.rs` (`js/ui-tabs.js` deleted).
5. Graph nodes (own gain, shape badges, delete, Shift-shelves; no Draw/Pan
   toggle), Effects naming, curves listed only with data, seek bar,
   tilted playback spectrum, theme follows the system.

Kept from this project although tempora removed them (not menu layout):
intro tour (the rail logo), watermark, graph zone strip, help pill, Live detail
rows. Graph interaction (`js/graph-interaction.js`) is still JS.

## Current state (pre-R1 snapshot — true until each port deletes it)

- **Classic scripts, one global scope (legacy, being replaced).**
  `index.html` loads classic `<script src="js/*.js">` tags in a fixed order
  (targets-and-state first) —
  all files share one global lexical scope until their port lands.
  Renaming a global or reordering scripts can break everything silently —
  check the load-order comment at the bottom of `index.html`. JS lines
  remaining is reported every phase (baseline 2026-12-25: 20,575 lines in
  `js/*.js` + 104 in `sw.js`).
- **Preserve every element ID and handler binding** when restructuring HTML
  until the owning panel is ported to Leptos. JS reads controls almost
  exclusively by `getElementById`. The layout is static markup in
  `index.html`; don't recreate duplicates of existing controls.
- **Cache-busting:** script tags carry `?v=YYYYMMDD-N` (kept in sync with
  `APP_ASSET_V` in `sw.js`, and with hard-coded `?v=` URLs in JS such as the
  briq processor URL, and the ui-core WASM URL in its boot shim). Bump all of them together whenever remaining JS
  behaviour changes, otherwise browsers may run a stale mix.
- Tailwind is a **static build** (`css/tailwind.css`, built by
  `css/build.sh` from `css/input.css` + `tailwind.config.js`, which scans
  `index.html`, `js/*.js` and `native/ui-core/src/*.rs` text) until R4. There is no runtime
  generation: a class constructed at runtime that never appears literally
  in a scanned file gets no CSS. Re-run `css/build.sh` after changing class
  strings, and run `tests/tailwind-coverage.py`. The WASM cores ship
  **SIMD128-only** variants (scalar binaries dropped 2026-12-24); loaders
  hard-require the simd128 probe.
- **Rust workspace** (`native/Cargo.toml`): shared dep pins + common
  release profile. Members: `app-core`, `ash-core`, `ash-host`, `briq`,
  `mybrir`, `upmix71`, `sw-core`, `recorder`, and (R0) `ui-core` — `ui-core` is built by trunk as a bin
  crate and is **not** in `default-members`, so per-crate and umbrella
  builds are unaffected. `mybrir` is the umbrella shim (one core per role
  binary, flat exports preserved because cores collide on
  `abi_version`/`alloc_bytes`/`process`); its `build.sh` builds all roles
  to `vendor/`. Per-crate `build.sh` scripts remain working fallbacks.
  Toolchain: trunk 0.22.3 pinned by `native/ui-core/build.sh` expectations
  (record version changes there + here); Leptos pinned in
  `[workspace.dependencies]`.

## Where to change what

| Task | File(s) |
|---|---|
| Speaker targets, `TARGET_BOUNDS_DB`, default target (`olive_all`), `state` | `js/targets-and-state.js` (+ option list in `index.html`) — rkyv port in R1 |
| Analyzer chain math, target RMSE/adherence | Rust only: ash-core `analyze_chain` (`native/ash-core/src/analyze_chain.rs`, incl. surround aggregate + post-stage relocation) via `analyzeChainWasm` in `js/ash-worker-pool.js`, golden-gated by `tests/analyze-chain-golden.json` in `tests/r2-oracle.mjs`. `js/calculation-engine.js` (139 lines) retains only the DOM finish, `isPipelineStageEffectivelyEnabled`, and `accumulateBiquadDbGridFreqs`; pre-boot recalcs no-op until the load-gated recalc |
| Graph drawing incl. ±2.5 dB bounds band (gated on `speakerTarget && targetBounds !== false`) | Rust only: ui-core `src/graph_render.rs` (registered as `window.renderCanvas`; ResizeObserver; boot stub in `js/calculation-engine.js`) |
| Playback spectrum, its detail (bands per octave) and the player-bar meters | ui-core `src/spectrum.rs` (own canvas `#spectrumCanvas` at 1 px per CSS px, so a frame never redraws the graph) and `src/meters.rs` (`#playerMeters`, `analyserPeak`), both drawn by the meter tick in `js/audio-engine.js` at the display rate (`meterFps`, default 10). Keep per-sample loops out of that tick: they made V8 optimize and discard it several times a second |
| Legend toggles, zoom/pan/hover, EQ node editing (drag, Shift shelf, delete, filter menu) | `js/graph-interaction.js`; node badges and shapes in ui-core `graph_render.rs` + `peq.rs` `NODE_SHAPES`; curves without data are hidden by `isCurveAvailable` in `js/calculation-engine.js` |
| Bounds button handler (dedicated, `aria-pressed`) + speaker-target select handler | `js/mushra-audition.js` |
| Playback DSP (EffeTune chain application, BRIR convolver) | `js/audio-engine.js`, IR prep in `js/brir-fft-and-parsers.js` |
| Realtime WASM engine (briq program compiler + worklet bridge) | `js/briq-worklet.js`, processor `js/briq-processor.js`; Rust core `native/briq/` (compiler in `src/compiler.rs`), built to `vendor/briq/` by `native/mybrir/build.sh` (role-briq; `native/briq/build.sh` fallback) |
| ASH catalog/SOFA/EQ-FIR fetching, sinc resampling | `js/ash-toolset.js` |
| ASH synthesis pipeline (must follow upstream order) | Rust: `native/ash-host/src/synth.rs` (job, grid, room, EQ, render) + `grid.rs`/`room.rs`; `js/ash-synthesis.js` keeps inputs, progress, state and export |
| Worker pool, job sharing, shared memory | `native/ash-host/src/{pool,shared,worker,state}.rs` → `vendor/ash-host/` via `native/ash-host/build.sh` (wasm-bindgen no-modules, global `ashHost`); set up in `js/ash-worker-pool.js` |
| App-shell disk cache (service worker: cache-first for `?v=`-versioned scripts/WASM, SWR for unversioned vendor assets; `APP_ASSET_V` must stay in sync with the `index.html` cache-buster, bump both together) | `sw.js` (repo root) is **generated** by `native/sw-core/build.sh` from `native/sw-core/src/lib.rs` (embedded-wasm `initSync` glue — do not hand-edit; registration inline in `index.html` unchanged) |
| ASH worker script (not a page `<script>`) | `js/ash-worker.js` (boot shim: loads ash-host, `workerStart`) |
| ASH WASM core (Rust, ABI 2: tempora's engine plus `analyze_chain` and SOFA parsing; rebuild via `native/mybrir/build.sh` role-ash → `vendor/ash-core/`, `native/ash-core/build.sh` fallback) | `native/ash-core/src/`; main-thread instance in `js/ash-worker-pool.js` |
| ASH WebGPU (spectrum averaging, DF calibration, uploads) | `native/ash-host/src/gpu.rs`; CPU fallback logs a warning |
| App-logic WASM core (undo hash, live-routing decisions, MUSHRA bias math, share-link codec, rkyv data assets) | `native/app-core/src/lib.rs` + `src/assets.rs` → `vendor/app-core/` (seeds in `native/app-core/seeds/`, archives in `native/app-core/assets/`, regenerated by `tests/r1-export-seeds.mjs` + the `gen-assets` bin) |
| Rexie IDB layer (same DB/stores as the JS persist layer; primary path for `persistIdb*` in `js/undo-redo.js` since R7 finale, raw-IDB fallback retained) | `native/app-core/src/idb.rs` (feature `idb`) → `vendor/app-core/idb/` via `native/app-core/build.sh` |
| R2 pure ports (parsers, main-corrections helpers, MUSHRA helpers, exporters, undo decisions) | `native/app-core/src/{parsers,corrections,mushra,exporters,undo}.rs` → `vendor/app-core/app-core.wasm`; all behind `tests/r2-oracle.mjs` (JS originals still serve) |
| Live routing (sink switching, recovery ladder, device lists, meters, wake lock) | Split: ui-core `live_island.rs` owns device-list refresh, latency readout, 1 Hz details/labels tick, devicechange and battery wiring (registered on `window`; JS implementations deleted); `js/live-routing.js` retains the recovery ladder, start/stop, wedge detector, and meter tap. Pure decisions in app-core `src/live.rs` (wired via `appLive*` wrappers; JS mirrors deleted — core-down defaults/aborts). Undo decisions (`poll/coalesce/diff` in app-core `src/undo.rs`) likewise wired via `appUndo*` wrappers. SAB/MSTP are feature-detected capability flags only — transports land in R5 (SAB) / with worker capture; the MediaStreamSource path remains the explicit fallback. Performance note: the 30 fps meter loop deliberately stays JS (reflective Rust per-frame calls would cost more); Rust owns only 1 Hz/event-driven cold paths |
| Wedge detector and recovery timing | app-core `src/wedge.rs` (state and all limits; `wedge_sample` over the `extern "C"` ABI); `detectAndRecoverWedge` in `js/live-routing.js` only reads the clocks, every ~250 ms from the meter loop, with ui-core's 1 Hz tick as backup. Gate: `tests/wedge-bench.py` (injected faults; `--root` for A/B) |
| Live input recorder | UI `native/ui-core/src/recorder.rs`; encoders (`encode.rs`: FLAC, WAV/RF64, MP3, Opus, Vorbis) and worker (`web.rs`) in `native/recorder/` → `vendor/recorder/` via its `build.sh`; boot shims `js/recorder-worker.js`, `js/recorder-worklet.js` (browsers without `MediaStreamTrackProcessor`). Owner rule: no memory while not recording, so the worker, WASM and track copy exist only during a recording and nothing of it is precached or preloaded. It writes to the origin's private file system, never to memory. Gates: `cargo test -p recorder`, `tests/recorder.py` |
| Track list and its persistence | ui-core `src/track_list.rs` (list in localStorage `mybrirTracks`, audio in IndexedDB `files` under `track:<id>`); playback in `js/audio-controls.js`, which calls `onAudioTracksChanged` |
| UI (Leptos CSR, trunk) | `native/ui-core/` → `vendor/ui-core/` via `native/ui-core/build.sh`, loaded by a module boot shim in `index.html`: layout (`src/layout.rs`), room drawer (`src/room_drawer.rs`), system theme (`src/theme.rs`), intro (`src/intro.rs`), PEQ/APO (`src/peq_island.rs`, `src/peq_handlers.rs`), preset library (`src/preset_library.rs`), Live panel (`src/live_island.rs`), graph renderer (`src/graph_render.rs`); state via `__peqBridge` in `js/ash-worker-pool.js`. JS remaining: see `tests/r7-budget.py`; the ≤250-line shim budget is not met (ASH toolset, live ladder, MUSHRA, upmix71, audio engine, graph interaction are still JS) |
| Upmix71 config params (migration, routing block assembly, auto-preamp, worst-case) | `native/upmix71/src/params.rs` → `vendor/upmix71/` behind `tests/r6-oracle.mjs` (JS `upmix71.js` orchestration still serves; routing/speaker gains were already core exports) |
| Graph geometry + interaction math (freq grid, axis mapping, ±2.5 dB bounds, zoom/pan/inverse/hit-test) | app-core `src/graph.rs` wired into `js/graph-interaction.js` via `appGraph*` wrappers (JS formulas deleted; null = no-op), oracle Parts 4–5; rasterizer in ui-core `graph_render.rs` (JS deleted; pixel-identical vs the former JS renderer, verified by canvas sampling) |
| WASM build system (cargo workspace, umbrella roles, ABI freeze) | `native/Cargo.toml` (workspace: shared dep pins + common release profile; member profiles removed), `native/mybrir/`, `tests/abi-inventory.py` + `tests/abi-inventory.txt` (export freeze, regenerate after intentional ABI changes); phased spec in `WORKSPACE-PLAN.md` |
| Advanced-settings controls (`adv*` IDs read by the synthesis job) | markup in `index.html`, Room drawer → Advanced settings; the basic ones and their preview graph (ui-core `room_preview.rs`) are on the Room home view |
| Rail tabs, side/bottom drawers, Display/Summing/Effects popovers (portaled to `<body>`), MUSHRA hand-off | ui-core `src/layout.rs`; markup and layout CSS in `index.html` |
| Room picker, RT60 sort, speaker map, previous/next room of a type | ui-core `src/room_drawer.rs` (views of the existing selects; sets them with `change` events) |
| Theme (follows the system) | inline resolver in `index.html` `<head>` + ui-core `src/theme.rs` |
| MUSHRA generation/LUFS | `js/mushra-loudness-and-generation.js` (RNG/shuffle/score/BS.1770/biquad/specs pure helpers ported in app-core `src/mushra.rs`) |
| MUSHRA deck/reveal | `js/mushra-audition.js` |

## Invariants — do not break

1. **ASH synthesis stays 1:1 with upstream** `generate_integrated_brir`:
   pseudo-BRIR direction-grid DF average (elevation-band reweighted), LF
   division/sub-BRIR chain, upstream crop, and export scaling
   `reduction_gain/max_amp`. Do not reintroduce invented LF warmth, band
   flattening, or arbitrary peak normalizations. ASH synthesis helpers were
   validated against upstream/SciPy — change them only with a numeric check.
   The engine is tempora's `ui-redesign` engine: shared-memory and
   worker-message paths give identical output, and each backend (CPU,
   WebGPU) is bit-identical to theirs; WebGPU and CPU differ only within the
   golden gates. Performance changes must remain bit-identical (hash-gated)
   unless the owner explicitly relaxes to the ≤1 PCM24 LSB golden
   tolerance. **Ash-core exception (owner decision 2026-12-21):** the Rust
   WASM kernels are gated at ≤ −80 dB rel. RMS vs golden
   (`tests/ash-core.mjs`, `tests/ash-wasm.py`, with `--gpu` and
   `--no-isolation`) instead of bit-identical; G10 parametric LM is
   trajectory-sensitive and reported against golden only. **No JS fallback
   (2026-12-21):** ash-core is mandatory; load/task failure aborts
   generation with an error (WebGPU failures fall back to WASM with a
   console warning).
2. **Playback semantics (briq mandatory, owner decision 2026-12-24):** IR preparation
   (`prepareBrirEffeTune`, `js/brir-fft-and-parsers.js`) mirrors upstream `prepareIr`
   (leading-silence slice, energy normalization, preset `dw/de/dl/pd/dc/co/dt/tr`).
   Realtime playback/live runs the briq Rust/WASM core (`js/briq-worklet.js`, built from
   `native/briq/` into `vendor/briq/`) via `pipelineToBriqChain` + the f32 IR
   channels from that same preparation; the WebAudio mirror branch
   (`buildDspBranch`/`prepareBrirConvolverBuffers`) was deleted — load/conversion
   failures throw, rebuilds keep the previous branch playing and surface
   `engineInfo.kind === "error"` (no silent fallback, no audio cut). The JS
   analyzer math in `js/calculation-engine.js` is unaffected (graph math, not
   audio nodes) and remains the analyzer engine until/unless ported behind
   its oracle (R2). The Equalizer APO overlay is compiled into the briq chain
   (end position) except in upmix71 surround mode, where the upmix71
   post-correction WebAudio chain owns it (that chain and the upmix71 JS
   mirror remain; `window.__forceWebAudioEngine` now selects only the
   upmix71 JS mirror). MUSHRA renders/audition use `renderBriqOffline`
   (js/briq-worklet.js) exclusively. Param-only preset
   edits patch the live node via `setParam` (no recreation); structural/IR/
   latency changes rebuild. The Live tab Details shows the
   active engine + latency (`liveDetailEngine`).
   `tests/equivalence.py` gates briq offline vs the frozen mirror baseline
   (≤ −100 dB rel RMS; do not `--save-baseline`).
   `tests/briq.mjs` gates the briq core against the frozen reference-engine
   goldens (`tests/effetune-golden.json`, captured by `tests/effetune-probe.py`
   before the vendor engine was removed); `tests/engine-benchmark.py` measures
   render/create/size against a baseline tree. The reference chain in
   `test_suite/` is the ground truth.
3. **Theme contract:** the theme follows the system setting (no toggle);
   `<html data-theme>` is always `dark` or `light`.
4. **Removed features stay removed** unless explicitly re-requested: Dry/Wet
   slider/buttons, the ISO frequency matrix table, and the MUSHRA
   speaker-target-finder (per-stimulus tag questions + predicted-target
   synthesis). MUSHRA stimuli are rating-only (0–100 score slider).
5. **Popovers must stay portaled** to `<body>`; in-flow popovers lose to the
   graph section's stacking context/canvas.
6. **`test_suite/` fixtures are reference data — treat as read-only.** The
   AS-043 reference BRIR defines correctness targets, with the RED Olive preset
   now at `tests/equivalence-preset.effetune_preset` (the factory preset is
   `Michelle's RED tuning`).
7. The ASH built-in catalog (`js/ash-catalog.js`, deleted in the R7
   finale) is served from the app-core rkyv archive
   (`catalog_spaces_json`/`catalog_datasets_json` via `appCatalog*` in
   `js/ash-worker-pool.js`, refreshed by `refreshAshCuratedCatalog` in
   `js/ash-toolset.js`). Regenerate via `tests/r1-export-seeds.mjs` +
   the `gen-assets` bin; `tests/r1-assets.mjs` gates rkyv vs seed JSON.

## Validation (always run before declaring done)

```sh
for f in js/*.js; do node --check "$f" || echo "FAIL $f"; done   # remaining JS syntax
cargo test -p briq --manifest-path native/Cargo.toml             # core host tests (as applicable)
cargo test -p ui-core -p ash-host --manifest-path native/Cargo.toml
sh native/ui-core/build.sh                                       # when ui-core changed (also ash-host/sw-core build.sh)
python3 -m http.server 8123                                     # serve repo root
python3 tests/abi-inventory.py --check                          # ABI freeze
```

Then the phase's numeric gates (briq/ash-core/equivalence/live-regression/
upmix71 as applicable — see the budget table), and exercise the change in a
real browser engine (headless Chromium via Playwright has been used
throughout: serve on 8123, abort other external requests unless testing
the ASH fetch paths, assert zero `pageerror`s, and screenshot-verify
visual changes). Notes from experience:

- The template track (`test_suite/20 - 看花.flac`) auto-loads, so playback
  tests need no file upload; reference preset/BRIR/headphone files can be fed via
  the real file inputs.
- Canvas assertions are most reliable via `getImageData` sampling (recompute
  plot geometry from `state.fMin/fMax/yMin/yMax`) plus a screenshot you
  actually view.
- Earlier ad-hoc Playwright scripts (`e2e*.py`) lived in the session temp
  dir, not the repo, and some reference long-removed UI — check before reuse.
- Number inputs render decimal separators per OS locale (`0,5` vs `0.5`);
  always read/write `.value` with `.`-decimal strings.

## Performance iteration (DSP/live path)

DSP changes follow a measure → single change → re-measure loop; no change
lands on listening impressions alone.

- **Harnesses live in `tests/`** (not session temp dirs):
  `tests/equivalence.py` renders the RED Olive fixture preset + reference BRIR
  offline through briq and diffs against the frozen mirror baseline in
  `tests/equivalence-baseline.json` (gate ≤ −100 dB rel RMS; never
  `--save-baseline` — that would refreeze from briq itself).
  `tests/live-regression.py` is the consolidated
  live/tab/library/autostart/replug/suspend suite. `tests/perf-idle.py`
  measures idle/live-silent main-thread CPU, heap, and timer ticks
  (headless = relative A/B only). `tests/perf-audit.js`
  is a paste-in-console inventory snippet (nodes by type, IR tail stats,
  heap, ctx latency).
- **Conditions card:** every CPU A/B uses the same preset, BRIR, devices,
  context rate/latencyHint, tab, and meter fps; record them with the
  numbers. CPU = browser Task Manager, 3 × 60 s median, live input running.
- **One optimization per iteration.** Gates in order: `node --check` →
  node-inventory delta is exactly the expected one → equivalence within
  tolerance → full live regression → CPU A/B. Keep if CPU improves ≥1 pt
  (or nodes drop with 0 audio diff and CPU neutral); revert the single
  change otherwise.
- **Stop rule:** target met, or two consecutive kept changes each yield
  <0.5 pt — then report the measured floor (convolver share from the
  no-IR A/B) instead of degrading quality to chase the number. The
  bit-identical constraint stands unless the owner explicitly relaxes it
  (cf. invariant 1).
- `tests/tab-usage.py` measures one tab like Chrome's Task Manager (graph, live,
  hidden): compare its `Mcycles/s`, since CPU % moves with core type and clock.
  `--js-flags "--trace-opt --trace-deopt"` finds V8 deopt loops, `--warm` skips
  start-up compilation. `tests/briq-bench.mjs` times the audio core per frame.
- README images: `tests/readme-shots.py` (screenshots), `tests/readme-charts.py`
  (benchmark charts), `tests/social-card.py` (link preview; bump its `?v=` in
  `index.html`).
- Headless Chromium cannot measure real-device CPU; owner Task Manager
  numbers are the authority for CPU, headless for correctness/equivalence.

## Misc

- Repo: `github.com/palipeli/pubicBRIReq`; `.gitignore` contains only
  `.DS_Store`. Do not commit unless the user asks.
- Keep changes minimal and consistent with surrounding style/naming; comments
  concise (no chain-of-thought in code comments).
- Dark/light styling lives in CSS custom properties at the top of
  `index.html` plus `[data-theme="light"]` overrides — check both themes for
  contrast/border changes. (Leptos panels from R4 must honour the same
  `[data-theme]` contract until the theme port replaces it.)
