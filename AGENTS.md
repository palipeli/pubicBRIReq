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
  `tests/ash-wasm.py`, `tests/live-regression.py`, briq-surround gates,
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
| Total WASM ≤ 2.5 MB | Sum of shipped `.wasm` bytes under `vendor/` (raw, on disk). Now 10,205,375 B, of which 1,821,393 B is the recorder and 1.83 MB the spatial player, loaded only while used — over budget (ash-core 1.91 MB dominates; briq-surround 774 KB, ui-core 1.25 MB, app-core 559 KB); size reduction (serde_json footprint, ash-core hdf5) is the main remaining budget work. Report per-binary sizes every phase. Audit script: `tests/r7-budget.py`. |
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
- **R6** — `briq-surround.js` → briq-surround; `ash-webgpu.js` → web-sys WebGPU.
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
watermark, graph zone strip, help pill, Live detail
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
  `mybrir`, `briq-surround`, `spatial`, `sw-core`, `recorder`, and (R0) `ui-core` — `ui-core` is built by trunk as a bin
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
| Playback spectrum, its detail (bands per octave) and the player-bar meters | ui-core `src/spectrum.rs` (own canvas `#spectrumCanvas` at 1 px per CSS px, so a frame never redraws the graph) and `src/meters.rs` (`#playerMeters`, `analyserPeak`; also turns the Spatial menu icon, which as a CSS animation cost about 100 Mcycles/s in the GPU process), both drawn by the meter tick in `js/audio-engine.js` at the display rate (`meterFps`, default 10). Keep per-sample loops out of that tick: they made V8 optimize and discard it several times a second |
| Legend toggles, zoom/pan/hover, EQ node editing (drag, Shift shelf, delete, filter menu) | `js/graph-interaction.js`; node badges and shapes in ui-core `graph_render.rs` + `peq.rs` `NODE_SHAPES`; curves without data are hidden by `isCurveAvailable` in `js/calculation-engine.js` |
| Bounds button handler (dedicated, `aria-pressed`) + speaker-target select handler | `js/mushra-audition.js` |
| Playback DSP (EffeTune chain application, BRIR convolver) | `js/audio-engine.js`, IR prep in `js/brir-fft-and-parsers.js` |
| Realtime WASM engine (briq program compiler + worklet bridge) | `js/briq-worklet.js`, processor `js/briq-processor.js`; Rust core `native/briq/` (compiler in `src/compiler.rs`), built to `vendor/briq/` by `native/mybrir/build.sh` (role-briq; `native/briq/build.sh` fallback) |
| ASH catalog/SOFA/EQ-FIR fetching, sinc resampling | `js/ash-toolset.js` |
| ASH catalog | built in (app-core), identical to the pinned upstream commit's files; only the Sync button downloads and parses them (app-core `src/csv.rs`) |
| When room/listener datasets load (first setting changed in the Room panel, Generate, surround on; never at boot, nor when a panel is only opened or clicked) | `wantAshDatasets` in `js/ash-synthesis.js`; an uploaded SOFA by `loadPersistedUserSofa` in `js/ash-toolset.js`. WASM memory never shrinks: decode large files through `ashDecodeCore` (`js/ash-worker-pool.js`), not the main core |
| ASH synthesis pipeline (must follow upstream order) | Rust: `native/ash-host/src/synth.rs` (job, grid, room, EQ, render) + `grid.rs`/`room.rs`; `js/ash-synthesis.js` keeps inputs, progress, state and export |
| Worker pool, job sharing, shared memory | `native/ash-host/src/{pool,shared,worker,state}.rs` → `vendor/ash-host/` via `native/ash-host/build.sh` (wasm-bindgen no-modules, global `ashHost`); set up in `js/ash-worker-pool.js` |
| App-shell disk cache (service worker: cache-first for `?v=`-versioned scripts/WASM, SWR for unversioned vendor assets; `APP_ASSET_V` must stay in sync with the `index.html` cache-buster, bump both together) | `sw.js` (repo root) is **generated** by `native/sw-core/build.sh` from `native/sw-core/src/lib.rs` (embedded-wasm `initSync` glue — do not hand-edit; registration inline in `index.html` unchanged) |
| ASH worker script (not a page `<script>`) | `js/ash-worker.js` (boot shim: loads ash-host, `workerStart`) |
| ASH WASM core (Rust, ABI 2: tempora's engine plus `analyze_chain` and SOFA parsing; rebuild via `native/mybrir/build.sh` role-ash → `vendor/ash-core/`, `native/ash-core/build.sh` fallback) | `native/ash-core/src/`; main-thread instance in `js/ash-worker-pool.js` |
| ASH WebGPU (spectrum averaging, DF calibration, uploads; started by `wantAshDatasets` or a generation, given back by `releaseCaches`, never at boot) | `native/ash-host/src/gpu.rs`; CPU fallback logs a warning |
| App-logic WASM core (undo hash, live-routing decisions, MUSHRA bias math, share-link codec, rkyv data assets) | `native/app-core/src/lib.rs` + `src/assets.rs` → `vendor/app-core/` (seeds in `native/app-core/seeds/`, archives in `native/app-core/assets/`, regenerated by `tests/r1-export-seeds.mjs` + the `gen-assets` bin) |
| Rexie IDB layer (same DB/stores as the JS persist layer; primary path for `persistIdb*` in `js/undo-redo.js` since R7 finale, raw-IDB fallback retained) | `native/app-core/src/idb.rs` (feature `idb`) → `vendor/app-core/idb/` via `native/app-core/build.sh` |
| R2 pure ports (parsers, main-corrections helpers, MUSHRA helpers, exporters, undo decisions) | `native/app-core/src/{parsers,corrections,mushra,exporters,undo}.rs` → `vendor/app-core/app-core.wasm`; all behind `tests/r2-oracle.mjs` (JS originals still serve) |
| Live routing (sink switching, recovery ladder, device lists, meters, wake lock) | Split: ui-core `live_island.rs` owns device-list refresh, latency readout, 1 Hz details/labels tick, devicechange and battery wiring (registered on `window`; JS implementations deleted); `js/live-routing.js` retains the recovery ladder, start/stop, wedge detector, and meter tap. Pure decisions in app-core `src/live.rs` (wired via `appLive*` wrappers; JS mirrors deleted — core-down defaults/aborts). Undo decisions (`poll/coalesce/diff` in app-core `src/undo.rs`) likewise wired via `appUndo*` wrappers. SAB/MSTP are feature-detected capability flags only — transports land in R5 (SAB) / with worker capture; the MediaStreamSource path remains the explicit fallback. Performance note: the 30 fps meter loop deliberately stays JS (reflective Rust per-frame calls would cost more); Rust owns only 1 Hz/event-driven cold paths |
| Wedge detector and recovery timing | app-core `src/wedge.rs` (state and all limits; `wedge_sample` over the `extern "C"` ABI); `detectAndRecoverWedge` in `js/live-routing.js` only reads the clocks, every ~250 ms from the meter loop, with ui-core's 1 Hz tick as backup. Gate: `tests/wedge-bench.py` (injected faults; `--root` for A/B) |
| Live input recorder | UI `native/ui-core/src/recorder.rs`; encoders (`encode.rs`: FLAC, WAV/RF64, MP3, Opus, Vorbis) and worker (`web.rs`) in `native/recorder/` → `vendor/recorder/` via its `build.sh`; boot shims `js/recorder-worker.js`, `js/recorder-worklet.js` (browsers without `MediaStreamTrackProcessor`). Owner rule: no memory while not recording, so the worker, WASM and track copy exist only during a recording and nothing of it is precached or preloaded. It writes to the origin's private file system, never to memory. Source "Live input" is the raw input before gain, BRIR and EQ; source "Spatial player" is its binaural sound before volume, EQ and effects (the renderer's preamp, solo, mute and gains are in it): the Spatial worker copies each block that was heard to the recorder's worker (`native/spatial/src/tape.rs`), so the page and the audio thread do nothing for it. Gates: `cargo test -p recorder`, `tests/recorder.py`, `tests/spatial-record.py TRACK` |
| File player | `js/audio-controls.js`: a track is only shown (name, length, position) until it is played, and again during live input, because the `<audio>` element and the 22 MB bundled file leave 15 MB behind for good (`parkAudioFile`, `wakeAudioFile`, `trackFile`). Gate: `tests/file-player.py` |
| Track list and its persistence | ui-core `src/track_list.rs` (list in localStorage `mybrirTracks`, audio in IndexedDB `files` under `track:<id>`); playback in `js/audio-controls.js`, which calls `onAudioTracksChanged` |
| UI (Leptos CSR, trunk) | `native/ui-core/` → `vendor/ui-core/` via `native/ui-core/build.sh`, loaded by a module boot shim in `index.html`: layout (`src/layout.rs`), room drawer (`src/room_drawer.rs`), system theme (`src/theme.rs`), PEQ/APO (`src/peq_island.rs`, `src/peq_handlers.rs`), preset library (`src/preset_library.rs`), Live panel (`src/live_island.rs`), graph renderer (`src/graph_render.rs`); state via `__peqBridge` in `js/ash-worker-pool.js`. JS remaining: see `tests/r7-budget.py`; the ≤250-line shim budget is not met (ASH toolset, live ladder, MUSHRA, briq-surround, audio engine, graph interaction are still JS) |
| briq-surround (upmix, surround; formerly upmix71) config params (migration, routing block assembly, auto-preamp, worst-case) | `native/briq-surround/src/params.rs` → `vendor/briq-surround/` behind `tests/r6-oracle.mjs` (JS `briq-surround.js` orchestration still serves; routing/speaker gains were already core exports) |
| Spatial player (E-AC-3 JOC object audio): playlists, transport, renderer settings, visualiser | ui-core `src/spatial/{mod,model,scene}.rs` (settings in `state.spatial`, library in IDB `spatialLibraryV1`, audio in files `spatialTrack:<key>`); markup `#spatialSection` and the drawer panels `playlist`/`renderer`/`spatial-details` in `index.html`. The room layer redraws only when the view changes, the sound layer in the meter tick; both give their memory back while the player is out of view |
| Spatial decoding and the 12-speaker binaural fold | `native/spatial/` (media reader, object positions, player, worker; fold in `native/briq-surround/src/fold.rs`) → `vendor/spatial/`; boot shims `js/spatial-worker.js`, `js/spatial-worklet.js`. The worker, both WASM modules and the track exist only while a track is loaded and are given back 60 s after a pause. Gates: `cargo test -p spatial`, `tests/spatial-worklet.mjs`, `tests/spatial-player.py TRACK` (no object-audio track is in the repo) |
| E-AC-3 JOC decoder | OpenJOC (Apache-2.0) at a pinned commit plus `native/openjoc/openjoc.patch` (settings in the C interface, FFTs, SIMD-friendly loops, no duplicate parsing or copies) → `vendor/openjoc/` via `native/openjoc/build.sh`. Compare every change with the previous build: `tests/openjoc-pcm.mjs OLD.wasm NEW.wasm FILE.eac3` |
| Room sets for surround and the spatial player | `captureSpeakerPairs` in `js/briq-surround-synth.js`; the player keeps the plain HRIR pairs in IDB `spatialHrirV1`, so a known listener starts without the ASH datasets |
| Which sound gets the BRIR | `js/audio-engine.js`: files and live input enter through `fileInputBus`/`liveInputBus`; what is binaural already goes through `binauralBus` and a second briq node with the same effects and no BRIR (`syncBinauralChain`), which exists only while needed. briq-surround takes the files, and the live input only if switched on there (`syncUpmix71Wiring`). Gate: `tests/routing.py [TRACK]` |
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
   (end position). briq-surround and the spatial player run before a second briq
   chain without the BRIR, and never touch the BRIR chain of the other sources
   (owner decision 2026-12-27); `window.__forceWebAudioEngine` selects only the
   briq-surround JS mirror. MUSHRA renders/audition use `renderBriqOffline`
   (js/briq-worklet.js) exclusively. Param-only preset
   edits patch the live node via `setParam` (no recreation), and an update that
   changes nothing in the chain does nothing; structural/IR/
   latency changes rebuild. In a real-time context the convolver runs in step with the
   render quantum (`set_host_block`, `Timing::InStep`) and adds no latency;
   offline renders keep the preset's. Quantum and device buffer are chosen
   together in `ensureAudioContextInitialized`: check every change with
   `tests/live-latency.py`. A closed node must hold no large buffers, since
   Chrome may never collect it (`tests/briq-node-churn.py`). The Live tab Details shows the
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
   slider/buttons, the ISO frequency matrix table, the intro tour, and the MUSHRA
   speaker-target-finder (per-stimulus tag questions + predicted-target
   synthesis). MUSHRA stimuli are rating-only (0–100 score slider).
5. **Naming (owner decision 2026-12-27):** no third-party trademarks for object
   audio in code, UI, docs or commits: the feature is "Spatial", the format
   "E-AC-3 JOC". The former upmix71 is "briq-surround"; `state.upmix71`, the
   `upmix71*` element IDs and the IDB key stay, because they hold saved settings.
6. **Popovers must stay portaled** to `<body>`; in-flow popovers lose to the
   graph section's stacking context/canvas.
7. **`test_suite/` fixtures are reference data — treat as read-only.** The
   AS-043 reference BRIR defines correctness targets, with the RED Olive preset
   now at `tests/equivalence-preset.effetune_preset` (the factory preset is
   `Michelle's RED tuning`).
8. The ASH built-in catalog (`js/ash-catalog.js`, deleted in the R7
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
briq-surround as applicable — see the budget table), and exercise the change in a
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
- `tests/tab-memory.py` measures the tab's memory stage by stage.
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

## Spatial player, measured 2026-12-27 (second pass)

Conditions: `tests/tab-usage.py`, headless Chromium, 26,424-tap room set, 48 kHz,
Retina scale. Headless numbers are relative only; compare Mcycles/s.

| Mode | CPU before | CPU now | Mcycles/s before | now |
|---|---|---|---|---|
| Live input, graph (same as `main`) | 10.2% | 10-11% | 174 | 172-183 |
| Spatial, 7.1.4, no live input | 30.1% | 16-17% | 574 | 295-300 |

- **Long bursts halve the worker's CPU time**: 43 ms blocks ran on slow, cold
  cores. The worker decodes 1.4 s at a time (`AHEAD` in `player.rs`) after
  sending the sound that is due; gains and room sets still apply 171 to 342 ms
  before they are heard. `AHEAD` 4 costs 1 point more and saves 1.5 MB.
- The page draws the visualiser in the meter tick (`spatialTick`), at `meterFps`.
- The decoder is single precision (FFTs, filterbanks, object matrices) with a
  size-class allocator: 4.6% -> 2.7% of a performance core, output within
  -134 dB of the previous build at every layout (`tests/openjoc-pcm.mjs`).
  OpenJOC's own `object_positions` test already failed with the previous patch.
- Memory without forced collections (`tests/tab-memory.py --no-gc`): live 143 MB,
  live + spatial 185-191 MB (178 before), stopped 146-148 MB. The owner's targets
  (< 180 MB, < 9% CPU) are **not met** headlessly; live input alone is at 9-11%.

### Generation edits (tempora main, ported to Rust 2026-12-27)

`Edits` in `native/ash-host/src/synth.rs`: the calibration basis, the EQ's parts
and the last four unscaled outputs are kept, so repeat, gain, target and factor
edits take 1-3 ms (5-10 ms before), bit-identical to a new computation
(`tests/ash-warm.py`). A changed setting generates by itself once listener and
room are loaded (`scheduleAshEarly`); Generate then only scales the result (2 ms).
**Left out (owner decision 2026-12-27):** rendering neighbouring settings ahead
on the GPU (`js/ash-webgpu-ahead.js`), because its buffers take hundreds of MB.
Do not port it unless asked. **Not ported yet:** the calibration filter design
on the GPU.

### Memory after a generation (2026-12-27)

A generation takes the tab from about 150 to 450-480 MB: the main engine grows
to 70 MB and up to seven workers have engines of their own. Everything is given
back by `scheduleAshReuseRelease` two minutes after the last one, or 5 s after a
speaker set; the datasets' impulse responses, idle workers and WebGPU already after
10 s (`releaseAshLoads`). Three rules, each once a leak of 40 to 190 MB:

- Nothing may keep an ash-core instance but `ashMainCoreState.ex`: a promise that
  resolved to it held the first engine for ever.
- `releaseCaches` also ends idle workers, and `renewAshMainCore` replaces every
  engine above 12 MB.
- Chrome does not hurry to collect dropped WASM memories, so the release
  allocates an untouched buffer, which makes it.

Gate: `tests/tab-memory.py --generate --no-gc --track TRACK` (also `--url` for the
deployed build): 278 MB before and 190 MB after the fix once idle, 339 and 270 MB
while Spatial plays.

## Live input, measured 2026-12-27 (2.3.2 against 2.4.0)

Conditions: `tests/tab-usage.py` (3 x 10 s, 15 s warm-up, limiter off, two runs
each), Apple M1, headless Chromium 161, factory preset and reference BRIR (26,424
taps), 48 kHz, Interactive, 10 fps. The fake microphone runs at 44.1 kHz, so Chrome
resamples it, and it is not BlackHole, so the limiter comes on unless switched off
(about 20 Minstr/s).

| | before | now |
|---|---|---|
| Graph in view: CPU / Minstr/s | 12.1-12.5% / 165 | 8.4-8.5% / 131 |
| Hidden tab: CPU / Minstr/s | 6.4% / 104 | 5.3-5.5% / 91 |
| Window in view but not in use | as graph | 5.9% / 107 |
| Memory after 75 s live (`footprint`) | 116 MB | 87 MB |
| Microphone to output (`tests/live-latency.py`) | 45.8 ms | 34-41 ms |
| Spatial: Mcycles/s / memory | 276 / 254 MB | 250 / 169 MB |

- Owner's targets: **under 90 MB** is met once settled in most runs (87-99 MB; about
  108 MB in the first 15 s). **Under 3% CPU is not met**: an empty page with a
  microphone and a worklet that only copies takes 2.8-3.4% here.
- What the audio costs, in Mcycles/s: Chrome's graph and wake-ups about 40, the BRIR
  26-33, the EQ's active bands 18. Longer buffers no longer help a hidden tab.
  **Left out (owner decision 2026-12-27):** folding the EQ into the BRIR's filter
  (about -17 Minstr/s), which needs a click-free exchange of the filter for every
  edit. Do not build it unless asked.
- Every page redraw costs about 5 Mcycles, whatever is drawn. Hence 2 fps while the
  window is not in use (`meter_gap_ms`).
- Garbage at boot matters: V8 keeps the pages. It was 26 MB, now 7 MB.
- WASM memory cannot shrink: never pass a whole file through a core that stays
  (ash-host took 3.8 MB to patch one header of ash-core).
- The fonts are cut to their text characters (no private-use icons, 0.2 instead of
  1 MB each). An icon from them needs a new subset.

### Personal HRTF, measured 2026-12-27 (2.4.0 against 2.4.1)

The owner's session: a 34 MB SOFA (10,226 directions, 40 MB decoded), AS-036, live
input. The figures above never loaded a listener, so they missed all of this.

| MB (`footprint`) | 2.4.0 | 2.4.1 |
|---|---|---|
| HRTF uploaded | 382-388 | 230-235 |
| 16-20 s after a generation | 286-317 | 199-211 |
| Reloaded, live input, 30 s | 112-122 | 109 |
| Then a click in the Room panel | 411-424 | 108 |

- The panels loaded the datasets on `pointerdown`/`focusin`, so looking was enough.
- `sofa_info`/`sofa_decode_*` copied the file at each call; they now read it in place
  (`Source`), `sofa_ir_rows` decodes in parts, and JS feeds the file in 4 MB pieces.
  Decoded values are identical; the decoder needs 128 instead of 220 MB.
- The analysis of a long BRIR leaves the main engine at 11 MB:
  `renewAshMainCoreSoon` replaces it.
- One untouched buffer only starts a collection; `collectAshSoon` allocates three.
- Gate: `tests/hrtf-memory.py FILE.sofa` (2.4.0 fails it). BRIRs are bit-identical
  with WebGPU off; with it on, an earlier start of the GPU gives its result
  (-129 dB from the CPU's) already for the first one.
- `tests/upmix-localization.py` does not run since before 2.4.0 (`computeRadix2FFT`
  is gone).
