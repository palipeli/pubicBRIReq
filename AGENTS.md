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
| Total WASM ≤ 2.5 MB | Sum of shipped `.wasm` bytes under `vendor/` (raw, on disk). Now 10,994,994 B, **over budget**. At start the page loads only ui-core (2.63 MB, of which about 1.4 MB is what the JS used to be plus the linked cores); app-core (0.57 MB) is for tests; the recorder (1.82 MB) and the spatial player (1.83 MB) load only while used. `tests/r7-budget.py` lists all. |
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
rows. 

## Current state (JS port finished 2026-12-28)

- **All page code is Rust** in `native/ui-core` (panels in `src/`, everything else
  in `src/app/`), one WASM module that links `app-core`, `ash-core` (analyzer
  kernels), `briq` (compiler), `briq-surround` (params, routing) and `ash-host`
  as libraries (`default-features = false`: their `ffi` feature holds the flat
  exports and the allocator of the standalone binaries). Hand-written JS:
  `js/worker.js` (boots every worker by its name) and `js/worklet.js` (all
  `registerProcessor` classes). Generated: `sw.js` and the wasm-bindgen glue in
  `vendor/`. Do not add JS files.
- **Names on `window`** (`state`, `audioEngine`, `recalculateAll`, …) are set by
  `expose`/`expose_async` (`src/js.rs`) for the tests, the console and
  `__peqBridge`. App code calls the Rust functions.
- **No ash-core instance at start.** Large jobs (SOFA, long BRIRs, generation)
  run in a separate instance (`app/cores.rs`) that is dropped afterwards, because
  WASM memory never shrinks. `ashMainCoreState.ex` is null while there is none.
- **Reference JS:** `tests/reference/` holds unchanged copies of former app
  scripts. The oracles compare Rust with them. They are not shipped: never edit
  them, never load them in the page.
- **Drawer tabs (owner decision 2026-12-28):** the rail holds only the workspace
  tabs. Files/Room, EQ/Surround and Player/Renderer sit in the head of their drawer;
  the graph's two drawers and the Spatial side drawer cannot be closed. Below 1024 px `place_drawer_tabs`
  (`layout.rs`) moves these tabs into the rail and the drawers close as before.
- **Preserve every element ID**: the Rust code, the tests and saved settings use
  them. The layout is static markup in `index.html`; don't recreate duplicates.
- **Cache-busting:** `?v=YYYYMMDD-N` in `index.html` (ui-core reads the version of
  everything else from `link[data-app]`) and `APP_ASSET_V` in
  `native/sw-core/src/lib.rs` (then its `build.sh`). Bump both together.
- Tailwind is a **static build** (`css/tailwind.css`, built by
  `css/build.sh` from `css/input.css` + `tailwind.config.js`, which scans
  `index.html`, `js/*.js` and `native/ui-core/src/**/*.rs` text). There is no runtime
  generation: a class constructed at runtime that never appears literally
  in a scanned file gets no CSS. Re-run `css/build.sh` after changing class
  strings, and run `tests/tailwind-coverage.py`. The WASM cores ship
  **SIMD128-only** variants (scalar binaries dropped 2026-12-24); loaders
  hard-require the simd128 probe.
- **Rust workspace** (`native/Cargo.toml`): shared dep pins + common
  release profile. Members: `app-core`, `ash-core`, `ash-host`, `briq`,
  `mybrir`, `briq-surround`, `spatial`, `sw-core`, `recorder`, and `ui-core` — `ui-core` is built by trunk as a bin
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
| Speaker targets, bounds | `native/app-core/seeds/targets.json`, then the `gen-assets` bin (+ option list in `index.html`); default target and `state`: ui-core `src/app/state.rs` |
| Analyzer chain math, target RMSE/adherence | ash-core `src/analyze_chain.rs`, called in process by ui-core `src/app/calc.rs` (also the DOM finish); golden: `tests/analyze-chain-golden.json` in `tests/r2-oracle.mjs` |
| Graph drawing incl. ±2.5 dB bounds band | ui-core `src/graph_render.rs` |
| Playback spectrum, its detail (bands per octave) and the player-bar meters | ui-core `src/spectrum.rs` (own canvas `#spectrumCanvas` at 1 px per CSS px, so a frame never redraws the graph) and `src/meters.rs` (`#playerMeters`, `analyserPeak`; also turns the Spatial menu icon, which as a CSS animation cost about 100 Mcycles/s in the GPU process), both drawn by the meter tick in `js/audio-engine.js` at the display rate (`meterFps`, default 10). Keep per-sample loops out of that tick: they made V8 optimize and discard it several times a second |
| Legend toggles, zoom/pan/hover, EQ node editing (drag, Shift shelf, delete, filter menu), bounds button, target select | ui-core `src/app/graph.rs`; node badges and shapes in `graph_render.rs` + `peq.rs` `NODE_SHAPES` |
| Auto EQ, Simplify | ui-core `src/app/corrections.rs` |
| Playback graph, meter tick, BRIR convolver | ui-core `src/app/engine.rs`; IR prep in ash-core, called by `app/brir.rs` |
| Realtime WASM engine | ui-core `src/app/briq.rs` (program, nodes, offline render), processor in `js/worklet.js`; core `native/briq/` → `vendor/briq/` |
| Audio core kernels | `native/briq/src/cascade.rs` (PEQ and tilt bands; stays loaded between blocks, so call `Engine::settle` before reading or changing an op's filter states), `fft.rs` (the convolver's own transforms and products, scrambled order), `limiter.rs`. Gates: `cargo test -p briq`, `tests/briq.mjs`, `tests/briq-edits.mjs OLD.wasm` (edits while playing, against an earlier build), `tests/limiter.py` |
| Output limiter | the core's port of Chrome's DynamicsCompressor (`limiter.rs`) in a briq node of its own. `wire_output` in ui-core `src/app/engine.rs` starts with the browser's node, which acts at once; `own_limiter` replaces it after a second. Gate: `tests/limiter.py` (the same to the last bit or two while nothing is limited) |
| ASH catalog/SOFA/EQ-FIR fetching, resampling | ui-core `src/app/ash_data.rs` |
| Uploaded room file | `own_room` in ui-core `src/app/ash_data.rs`: a room without a catalog id. Every generation uses it, across reloads, until it is unloaded or a catalog room is chosen; MUSHRA rooms come from the catalog. Gate: `tests/own-room.py` (network) |
| ASH catalog | built in (app-core), identical to the pinned upstream commit's files; only the Sync button downloads and parses them (app-core `src/csv.rs`) |
| When room/listener datasets load (first setting changed in the Room panel, a generation, surround on; never at boot, nor when a panel is only opened or clicked) | `want_loaded` in ui-core `src/app/ash_synth.rs`; an uploaded SOFA in `ash_data.rs`. WASM memory never shrinks: decode large files in an instance of their own (`app/cores.rs`) |
| When a BRIR is generated: by itself, at once after a changed room, listener or setting, 150 ms after the last step of a dragged speaker or a number field (owner request 2026-12-29; no Generate button, `#ashSynthesizeBtn` is **Export IR**) | `changed`, `cancel_auto`, `settled` in ui-core `src/app/ash_synth.rs`. A run whose settings changed meanwhile is not published; undo and loading or unloading a BRIR cancel it; the session restore starts none. Gate: `tests/auto-brir.py` (network) |
| ASH synthesis pipeline (must follow upstream order) | Rust: `native/ash-host/src/synth.rs` (job, grid, room, EQ, render) + `grid.rs`/`room.rs`; inputs, progress, state and export in ui-core `src/app/ash_synth.rs` |
| Worker pool, job sharing, shared memory | `native/ash-host/src/{pool,shared,worker,state}.rs` → `vendor/ash-host/` via `native/ash-host/build.sh` (wasm-bindgen no-modules, global `ashHost`, for the workers; the page links the crate); set up in ui-core `src/app/cores.rs` |
| App-shell disk cache (service worker: cache-first for `?v=`-versioned scripts/WASM, SWR for unversioned vendor assets; `APP_ASSET_V` must stay in sync with the `index.html` cache-buster, bump both together) | `sw.js` (repo root) is **generated** by `native/sw-core/build.sh` from `native/sw-core/src/lib.rs` (embedded-wasm `initSync` glue — do not hand-edit; registration inline in `index.html` unchanged) |
| Worker script | `js/worker.js` (workers named `ash`, `recorder`, `spatial`) |
| ASH WASM core (Rust, ABI 2: tempora's engine plus `analyze_chain` and SOFA parsing; rebuild via `native/mybrir/build.sh` role-ash → `vendor/ash-core/`, `native/ash-core/build.sh` fallback) | `native/ash-core/src/`; the page's temporary instances in ui-core `src/app/cores.rs` |
| ASH WebGPU (spectrum averaging, DF calibration, uploads; started by `wantAshDatasets` or a generation, given back by `releaseCaches`, never at boot) | `native/ash-host/src/gpu.rs`; CPU fallback logs a warning. It runs in a hidden iframe of its own, removed with it, because Chrome keeps its upload memory for as long as the document lives. Owner: do not turn WebGPU off |
| App logic (undo, live-routing decisions, MUSHRA math, share links, data assets) | `native/app-core/src/`, linked into ui-core; `vendor/app-core/app-core.wasm` exists for the oracles only (seeds in `native/app-core/seeds/`, archives in `assets/`, made by the `gen-assets` bin) |
| Saved state (IndexedDB, localStorage) | ui-core `src/app/persist.rs`; undo history `app/undo.rs`. Gate: `tests/r1-idb.py` |
| Parsers, corrections, MUSHRA, exporters, undo rules | `native/app-core/src/`, gated by `tests/r2-oracle.mjs` |
| Live routing (sink switching, recovery ladder, wedge detector, meters, wake lock) | ui-core `src/app/live.rs`; device lists, latency readout and 1 Hz details in `src/live_island.rs`; decisions in app-core `src/live.rs` |
| Wedge detector and recovery timing | app-core `src/wedge.rs` (state and all limits; `wedge_sample` over the `extern "C"` ABI); `detectAndRecoverWedge` in ui-core `src/app/live.rs` only reads the clocks, every ~250 ms from the meter loop, with ui-core's 1 Hz tick as backup. Gate: `tests/wedge-bench.py` (injected faults; `--root` for A/B) |
| Live input recorder | UI `native/ui-core/src/recorder.rs`; encoders (`encode.rs`: FLAC, WAV/RF64, MP3, Opus, Vorbis) and worker (`web.rs`) in `native/recorder/` → `vendor/recorder/` via its `build.sh`; boot in `js/worker.js` and `js/worklet.js` (browsers without `MediaStreamTrackProcessor`). Owner rule: no memory while not recording, so the worker, WASM and track copy exist only during a recording and nothing of it is precached or preloaded. It writes to the origin's private file system, never to memory. Source "Live input" is the raw input before gain, BRIR and EQ; source "Spatial player" is its binaural sound before volume, EQ and effects (the renderer's preamp, solo, mute and gains are in it): the Spatial worker copies each block that was heard to the recorder's worker (`native/spatial/src/tape.rs`), so the page and the audio thread do nothing for it. Gates: `cargo test -p recorder`, `tests/recorder.py`, `tests/spatial-record.py TRACK` |
| File player | ui-core `src/app/controls.rs`: a track is only shown (name, length, position) until it is played, and again during live input, because the `<audio>` element and the 22 MB bundled file leave 15 MB behind for good (`parkAudioFile`, `wakeAudioFile`, `trackFile`). Gate: `tests/file-player.py` |
| Track list and its persistence | ui-core `src/track_list.rs` (list in localStorage `mybrirTracks`, audio in IndexedDB `files` under `track:<id>`); playback in `src/app/controls.rs`, which calls `onAudioTracksChanged` |
| UI panels (Leptos) | `native/ui-core/` → `vendor/ui-core/` via its `build.sh`: layout (`src/layout.rs`), room drawer, theme, PEQ/APO (`peq_island.rs`, `peq_handlers.rs`), preset library, Live panel, graph renderer; state via `__peqBridge` (`src/app/bridge.rs`) |
| briq-surround (upmix, surround; formerly upmix71) | page side ui-core `src/app/surround.rs`; params, routing and preamp in `native/briq-surround/src/`. Gates: `tests/r6-oracle.mjs`, `tests/briq-surround-*.mjs`, `tests/briq-surround-wasm.py` (against the former WebAudio stage in `tests/reference/surround-stage.js`) |
| Spatial player (E-AC-3 JOC object audio): playlists, transport, renderer settings, visualiser | ui-core `src/spatial/{mod,model,scene}.rs` (settings in `state.spatial`, library in IDB `spatialLibraryV1`, audio in files `spatialTrack:<key>`); markup `#spatialSection` and the drawer panels `playlist`/`renderer`/`spatial-details` in `index.html`. The room layer redraws only when the view changes, the sound layer in the meter tick; both give their memory back while the player is out of view |
| Spatial decoding and the 12-speaker binaural fold | `native/spatial/` (media reader, object positions, player, worker; fold in `native/briq-surround/src/fold.rs`) → `vendor/spatial/`; boot in `js/worker.js`, output in `js/worklet.js`. The worker, both WASM modules and the track exist only while a track is loaded and are given back 60 s after a pause. Gates: `cargo test -p spatial`, `tests/spatial-worklet.mjs`, `tests/spatial-player.py TRACK` (no object-audio track is in the repo) |
| E-AC-3 JOC decoder | OpenJOC (Apache-2.0) at a pinned commit plus `native/openjoc/openjoc.patch` (settings in the C interface, FFTs, SIMD-friendly loops, no duplicate parsing or copies) → `vendor/openjoc/` via `native/openjoc/build.sh`. Compare every change with the previous build: `tests/openjoc-pcm.mjs OLD.wasm NEW.wasm FILE.eac3` |
| Room sets for surround and the spatial player | surround: `hrirs` and `generate` in ui-core `src/app/surround.rs`. Spatial (owner request 2026-12-29: never heard without the room): `ensure_set`, `follow` in `src/spatial/mod.rs`; a set belongs to `ash_synth::room_key` and is generated when a room, listener, setting or layout is chosen while the player is in use, else before a track plays, always at the High resolution; a failure is an error, there is no dry fallback. A saved set plays without the ASH datasets. Gate: `tests/spatial-room.py TRACK` (network) |
| Room or listener being downloaded, in the bars of the Room panel and the Spatial player | `download_shown`, `Progress` in ui-core `src/app/ash_data.rs`; `show_download` in `ash_synth.rs` and `spatial/mod.rs`. Gate: `tests/room-download.py` (network) |
| Which sound gets the BRIR | ui-core `src/app/engine.rs`: files and live input enter through `fileInputBus`/`liveInputBus`; what is binaural already goes through `binauralBus` and a second briq node with the same effects and no BRIR (`syncBinauralChain`), which exists only while needed. briq-surround takes the files, and the live input only if switched on there (`syncUpmix71Wiring`). Gate: `tests/routing.py [TRACK]` |
| Graph geometry (freq grid, axis mapping, bounds, zoom, hit-test) | app-core `src/graph.rs`, oracle Parts 4–5 |
| WASM build system (cargo workspace, umbrella roles, ABI freeze) | `native/Cargo.toml` (workspace: shared dep pins + common release profile; member profiles removed), `native/mybrir/`, `tests/abi-inventory.py` + `tests/abi-inventory.txt` (export freeze, regenerate after intentional ABI changes); phased spec in `WORKSPACE-PLAN.md` |
| Advanced-settings controls (`adv*` IDs read by the synthesis job) | markup in `index.html`, Room drawer → Advanced settings; the basic ones and their preview graph (ui-core `room_preview.rs`) are on the Room home view |
| Rail tabs, side/bottom drawers, Display/Summing/Effects popovers (portaled to `<body>`), MUSHRA hand-off | ui-core `src/layout.rs`; markup and layout CSS in `index.html` |
| Room picker, RT60 sort, speaker map, previous/next room of a type | ui-core `src/room_drawer.rs` (views of the existing selects; sets them with `change` events) |
| Version and commit on hovering the logo | `data-name`/`data-desc` of `.rail-logo` in `index.html`, written by `native/stamp.sh VERSION`. Release: commit everything, stamp, commit `index.html` alone, tag that commit |
| Finished progress bars (result, "fetch · render" times, `RESULT_MS`) | `show_result` in ui-core `src/app/ash_synth.rs`, `ensure_set` in `src/spatial/mod.rs`; a toast only if no bar is in sight. Fetch time is `loaded_ms` in `ash_data.rs`: the time any dataset was loading since the last BRIR |
| What is built only when needed: rows of an EQ card (when it comes within 400 px of the visible part), the room list (when opened), the angles of the surround speakers (a select has only its value until it is used: set it with `surround::show_angle`, not `.value`) | `Rows` in ui-core `src/peq_island.rs`, `opened` in `src/room_drawer.rs`, `show_angle`/`offer_angles` in `src/app/surround.rs`. Gate: `tests/on-demand.py` |
| Curves and prepared impulse response of the stored BRIR, so that a start needs no ash-core (IDB `kv` `brirReadyV1`; keyed by BRIR, settings and asset version: bump the cache-buster when the analysis changes) | `held`, `keep`, `load_kept` in ui-core `src/app/brir.rs`. Gate: `tests/start-kept.py` |
| Theme (follows the system) | inline resolver in `index.html` `<head>` + ui-core `src/theme.rs` |
| MUSHRA | ui-core `src/app/mushra.rs`; pure helpers in app-core `src/mushra.rs` |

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
   (ash-core `prepare_ir`) mirrors upstream `prepareIr`
   (leading-silence slice, energy normalization, preset `dw/de/dl/pd/dc/co/dt/tr`).
   Realtime playback/live runs the briq Rust/WASM core (ui-core `src/app/briq.rs`, built from
   `native/briq/` into `vendor/briq/`) via `pipelineToBriqChain` + the f32 IR
   channels from that same preparation; the WebAudio mirror branch
   (`buildDspBranch`/`prepareBrirConvolverBuffers`) was deleted — load/conversion
   failures throw, rebuilds keep the previous branch playing and surface
   `engineInfo.kind === "error"` (no silent fallback, no audio cut). The Equalizer APO overlay is compiled into the briq chain
   (end position). briq-surround and the spatial player run before a second briq
   chain without the BRIR, and never touch the BRIR chain of the other sources
   (owner decision 2026-12-27). MUSHRA renders/audition use `renderBriqOffline`
   (`src/app/briq.rs`) exclusively. Param-only preset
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
   (`src/assets.rs`). Edit the seeds and run the `gen-assets` bin; `tests/r1-assets.mjs` gates rkyv vs seed JSON.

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
(`tests/ash-warm.py`).
**Left out (owner decision 2026-12-27):** rendering neighbouring settings ahead
on the GPU (`js/ash-webgpu-ahead.js`), because its buffers take hundreds of MB.
Do not port it unless asked. **Not ported yet:** the calibration filter design
on the GPU.

### Memory after a generation (2026-12-27)

A generation takes the tab from about 150 to 450-480 MB: the main engine grows
to 70 MB and up to seven workers have engines of their own. Everything is given back by `schedule_release` 10 s after the last one (`KEEP_MS`, 20 s until
2026-12-29), or 5 s after a speaker set; only the listener's grid (4 MB) stays two minutes more. Three rules, each once a leak of 40 to 190 MB:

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

## JS port, measured 2026-12-28 (2.4.1 against 2.5.0, the all-Rust page)

Conditions: Apple M1, headless Chromium, old and new served locally and run in
turn; medians of 5 for the start, of 3 rounds for CPU.

| | 2.4.1 | Rust page |
|---|---|---|
| Hand-written app JS | 27 files | 2 files, 393 lines |
| Start: requests / bytes (decoded) | 34 / 6.47 MB | 8 / 4.12 MB |
| First graph, empty cache / warm | 338 / 164 ms | 304 / 150 ms |
| JS heap | 4.8 MB | 3.4 MB |
| Memory: loaded / 3 BRIRs / released | 94 / 445 / 174 MB | 78 / 362 / 166 MB |
| Live input with graph: CPU, Mcycles/s | 10.9%, 119 | 10.8%, 119 |

- Live CPU is level with 2.4.1 (three alternating rounds, `--warm 60`, median
  Mcycles/s): graph 119 / 119, without spectrum 110 / 106, Live tab 111 / 112, hidden
  69 / 69, through surround 157 / 146 (memory there 151 / 108 MB). Settled live memory
  is level too (86-91 MB). Charts: `tests/build-compare-charts.py` -> `test_suite/perf-*.png`.
- The first Rust page used up to 9% more on the Live tab: `J::get` in the meter tick
  (lookup by name, handles, garbage), 2,700 instead of 840 calls into JS a second.
  Code that runs several times a second reads through the typed getters of
  `src/app/quick.rs` and calls Rust directly, never through `window`. `opt-level = 3`
  for ui-core made no clear difference (+0.8 MB).
- In the first minute the larger module costs about 5% more while V8 optimises it:
  compare builds with `--warm 60`.
- **Simplify** gives other filters than before: rejected trials used to overwrite
  the working bands (shared JS objects). Without that sharing the old code gives
  the same result as the Rust one.
- **Removed:** the WebAudio stage of briq-surround (`__forceWebAudioEngine`), the
  fallback of its WASM one; a failure now shows as an error.
- Not checked: playback of a real E-AC-3 JOC track (`tests/spatial-player.py TRACK`,
  `tests/spatial-record.py TRACK`).
- Personal HRTF (synthetic SOFA, 41 MB, `tests/hrtf-memory.py`): 18 s after a
  generation 194 MB (207 before), reloaded with live input 108 MB (113).

## Memory after a generation, measured 2026-12-28 (2.5.0 against 2.5.1)

Owner's target: about 100 MB with live input after a generation, for 8 GB laptops.
Conditions: Apple M1 with 8 GB, headless Chromium, the owner's 34 MB HRTF, a
70,204-sample BRIR, live input running, **no debugger attached**
(`tests/generation-memory.py FILE.sofa`).

| MB (`footprint`) | 2.5.0 | 2.5.1 |
|---|---|---|
| Reloaded, live input | 119 | 103-104 |
| Right after three BRIRs | 402 | 378-381 |
| 40 s later | 215 (158 after its two minutes) | 89-91 |
| 40 s after another edit | 213 | 85-86 |

- **Measure without a debugger.** DevTools and Playwright keep a copy of every
  downloaded file in the tab (4 to 9 MB a room), and a reload keeps the old page's
  garbage in the same process: restart the browser between the stages.
- **A view keeps a whole WASM memory.** Closed worklet processors are never
  collected and still had `outViews`: every BRIR left an engine behind. The rules for
  idle engines are at the top of `js/worklet.js`; `load_program(0)` empties one.
- **WebGPU has a document of its own** (`open_frame` in `gpu.rs`): Chrome gives upload
  memory back (20 MB in the tab, 30 MB in the GPU process) only with the document.
  Objects from there fail `instanceof`, so `js::settle` takes any promise.
- What edits reuse goes after 20 s (`KEEP_MS`) instead of two minutes. A generation
  after that takes about half a second with a personal HRTF, which is read again.
- The ash-core instance goes 8 s after each analysis, with its module, whatever its
  size, and so do idle workers: they know only the memory they started with.
- The BRIR is held twice, raw and as played (six times before); undo steps read theirs
  from the store. Undo and redo load the engine **before** they apply a step: an
  analysis afterwards counts as a new change and clears the redo list.
- BRIRs are bit-identical to 2.5.0 with WASM and with WebGPU. Live CPU is level (hidden
  tab, two rounds: 118 and 119 Minstr/s before, 116 now). `--root` trees for A/B need
  `test_suite/` too: without the factory preset the EQ is missing.

## Open EQ drawer and 13 layouts, measured 2026-12-29 (`main` 2.5.1 against `more-speakers`)

Conditions: Apple M1 with 8 GB, headless Chromium, factory preset and reference BRIR,
a real E-AC-3 JOC track, 7.1.4, `tests/tab-usage.py` (3 x 7-10 s), one browser at a time.

| CPU, % of a core | `main` | branch before | branch now |
|---|---|---|---|
| Live input, graph | 9.9-11.0 | 12.4 | 10.9 |
| Spatial, graph in view | 17.4-18.2 | 27.2 | 16.4 |
| Spatial tab | 17.4 | 18.0 | 16.2 |
| Hidden tab: live / Spatial / both | 6.8 / 9.8 / 12.1 | 6.6 / 9.6 / 12.4 | 6.1 / 10.1 / 12.8 |

| Memory, MB | `main` | branch before | branch now |
|---|---|---|---|
| Live input, graph, settled | 94 (104-109 with its EQ drawer open) | 105-113 | 102 |
| Hidden tab: Spatial / both | 149-152 / 148-151 | 169 / 174 | 156 / 159 |

- **The layers of the whole page were rebuilt** (`PaintArtifactCompositor::Update`) at
  every step of the Spatial icon's ring (10/s) and of the Live dot (2/s): 0.9 ms on
  `main`, 9 ms with the EQ drawer in view. `will-change` does not prevent it for a
  rotation, nor for an opacity from or to exactly 1. So the ring turns on a canvas
  (`Ring` in `meters.rs`) and the dot goes to 0.999. Whatever moves all the time must
  keep that pass at 0: check with a trace.
- EQ cards out of sight are not laid out or painted (`content-visibility`).
- Speaker sets stay in JS arrays (`remap_set`, `silent_in`): up to 27 MB would stay in
  ui-core's memory for good.
- **Targets of the owner (live 90 MB and 2%, Spatial 150 MB and 8%) are not met.** An
  empty page with a microphone and a worklet that copies takes 4.4% and 28 MB here.
  Of our own code live input takes about 0.5% (DSP) and 0.75% (page) of a performance
  core; the Spatial worker 3.8% (decoder 2.8%, fold 0.8%).
- Tried without gain, not kept: fat LTO for OpenJOC (bit-identical, 7% smaller, same
  speed), two terms per pass in the fold (1%), no universal Tailwind variables.
- **Measuring memory:** Playwright forces the light theme while attached. Detaching on a
  dark system animates every colour and leaves 30-60 MB: `emulate_media(color_scheme="null")`
  first. A real change of the system theme costs the same.
- `tests/spatial-player.py` fails 4 checks with other tracks than the one it was
  written for (tags, library, repeat, end), before and after this change.

## Audio core on the efficiency cores, measured 2026-12-29 (`fd2c220` against now)

Conditions: Apple M1 with 8 GB, factory preset and reference BRIR (26,424 taps), 48 kHz,
512-frame blocks. macOS runs a background tab's audio on the efficiency cores, so the core
is measured there too: `taskpolicy -b`, cycles from `/usr/bin/time -l`, per frame.

| Cycles per frame | Fast core before | now | Efficiency core before | now |
|---|---|---|---|---|
| Whole chain | 287 | 156 | 489-503 | 308 |
| BRIR | 136 | 81 | 293-300 | 158-167 |
| EQ (43 bands) | 137-142 | 74 | 172 | 150 |
| Limiter at rest / limiting | Chrome's | 4 / 83 | Chrome's | 29 / 140 |

| Tab, live input | Before | Now |
|---|---|---|
| Hidden, limiter off (BlackHole), 3 pairs: CPU, Minstr/s | 5.3-5.5%, 89 | 4.6-4.8%, 71 |
| Hidden, limiter on, 2 pairs | 6.0-6.5%, 108 | 4.9-5.1%, 78 |
| Graph in view, limiter on, 2 pairs | 10.5-10.9%, 125 Mcycles/s | 9.4%, 107 Mcycles/s |
| Hidden, live and Spatial, 2 pairs | 13.3-13.6%, 196 Mcycles/s | 11.9-12.0%, 177 Mcycles/s |

Memory is level (hidden 93-103 MB before and after). `tests/tab-usage.py`, 20 s warm-up, builds in turn.

- **What helps a fast core can hurt an efficiency core.** The first new EQ form took 151 -> 84
  cycles on one and 194 -> 290 on the other. There a register copy costs as much as a
  multiply-add, and long dependent chains are not hidden. Measure both.
- EQ: the direct form II divided by b2 needs four multiply-adds a band and no copy; bands of a
  group work a frame apart. The history must be found again after an edit (`history`): the
  tilt shelves have a pole on a zero, so that equation can be singular.
- BRIR: spectra stay in scrambled order, and C Z is summed instead of keeping the mirrored
  spectra. rustfft is gone from the core: 729 -> 221 KB, with the limiter.
- Chrome's DynamicsCompressor takes logarithms, powers and a sine per frame, always.
- Chrome's own share: with the effects and the limiter out of the graph the hidden tab still
  takes about 3.2% and 39-42 Mcycles/s.
- Fixed on the way: with blocks under 240 frames a tilt edit started its ramp over in every
  block and ended in a jump.
- Not done: bands in f32 (two per vector) would save about 3% of the tab, at a higher noise floor.

## Memory of a background tab, measured 2026-12-29 (2.6.0; nothing changed)

`footprint` of the hidden tab without a debugger, live input with the reference preset and
BRIR, Apple M1 with 8 GB, headless Chromium.

| MB | 45 s hidden | after 2 minutes |
|---|---|---|
| 2.6.0 (12 runs) | 107 | 90 (88-95) |
| 2.5.1 (2 runs) | 98 | 84 (83, 85) |
| 2.6.0 without the EQ panel (2 runs) | 98 | 83 (79, 87) |
| 2.6.0 without live input (2 runs) | 87 | 73 (71, 75) |
| 2.6.0 started on the Live tab (4 runs) | 95 | 82 (80-84) |

- **Chrome purges a hidden tab only after about two minutes.** Compare no earlier than that, with
  at least four runs: single ones differ by 3 to 7 MB. The 103 MB in the notes of 2.6.0 were
  taken after half a minute.
- Where it goes: an empty page 19 MB, with a microphone and a worklet 26, our HTML alone 37, the
  app started 66, with preset and BRIR 73-78. Compiling ui-core costs 5 MB. The audio core holds
  3.1 MB of WASM memory, the limiter 0.4. The rest is Chrome's, in small pieces.
- The 6 MB since 2.5.1 are the layout of the open EQ panel: 3.7 MB of live Blink objects and
  about as much in the gaps between them. Hiding it later does not close the gaps, but a page that
  starts on the Live tab (it reopens on the last one) never lays the panel out.
- Tried without a gain that shows in the total, not kept: `display: none` on the app while hidden;
  asking for a collection when the tab is hidden (`collect_soon`,
  `measureUserAgentSpecificMemory`); laying out only the first EQ card until the panel is used
  (2 MB less Blink heap, 89.0 against 88.5 MB in total over 4 runs each); no transitions,
  shadows or universal Tailwind variables; `overflow: clip` around the drawer, which does not
  limit how far ahead Chrome prepares `content-visibility: auto`.

## Memory while BRIRs generate by themselves, measured 2026-12-29 (`e894d4e` against now)

Conditions: Apple M1 with 8 GB, headless Chromium, no debugger, the owner's 34 MB HRTF, live
input, 24 changes in the Room panel 0.8 s apart
(`tests/generation-memory.py FILE.sofa --part edits --timeline`). The owner saw 268 MB: the
plateau 10 to 20 s after a change. Every change starts it again, where the button did it once.

| MB (`footprint`), time after the last change | Before | Now |
|---|---|---|
| 0-3 s | 473 | 482 |
| 4-8 s | 384-440 | 334-355 |
| 10-19 s | 227-272 | 147-177 |
| 20-24 s | 137-182 | 130-132 |
| 40 s | 98-110 | 103-107 |

| Change to BRIR, ms | Before | Now |
|---|---|---|
| At once, gain / room | 57 / 93 | 53 / 92 |
| After 13 s, gain / room | 150 / 167 | 203 / 264 |
| After 26 s, gain | 588 | 193 |

- **The finished grid outlives the engine** (`spare_grid` in ash-host `state.rs`), so the engine
  (80 MB after a room with long responses) can go after 10 s: a listener is not read and
  decoded again. BRIRs are bit-identical, for an uploaded and a catalog listener.
- The listener's responses (40 MB) go 10 s after they came and workers 10 s after they were
  needed, not after the last change of anything.
- **A closure on a JS node must not own the Rust node that owns the JS node**: no collector sees
  through that circle. Every BRIR left an AudioWorkletNode behind (185 after 185 rebuilds,
  now 1; gate in `tests/briq-node-churn.py`). They were small: settled memory is the same.
- Not improved: the peak while changing (engine, seven workers, WebGPU) and CPU, which was level
  (hidden tab 5.4-5.6% before, 5.1-5.7% now; graph 10.4-10.7%, 7.9-9.9%, within the noise).
  In the owner's trace the busy seconds were a reload and the window being resized.

## Live input after a start, measured 2026-12-30 (`d02e3e8` against now)

From the owner's traces (163 MB, 5% in Task Manager, taken after two DevTools recordings and a
heap snapshot, with a password manager and an ad blocker). Conditions: Apple M1 with 8 GB,
headless Chromium 161, no debugger, factory preset, reference BRIR, 48 kHz
(`tests/live-memory.py`). "As the owner": a content script that walks the page
(`--extension`) and a reload in the same process (`--reloads 1`).

| MB (`footprint`) | Before | Now |
|---|---|---|
| New browser, in view, 20 s / settled | 109 / 78 | 100 / 72 |
| As the owner, in view, settled | 95 | 82 |
| As the owner, 70 s in view, then hidden | 93.5 | 81.5 |
| Hidden right after the start, 75 s | 106 (as the owner) | 85-99 |
| The owner's DevTools sequence: after the snapshot / DevTools closed | 133 / 111 | 110 / 97 |

| Live input | Before | Now |
|---|---|---|
| Hidden tab, Minstr/s | 74.4 | 71.4 |
| In view, Minstr/s | 109.2 | 107.8 |

- **DevTools adds 25 to 45 MB**: copies of every download (base64, 4/3 of the size), script and
  WASM debug data. Read Task Manager in a tab that never had it open.
- **A WebP painted while it still arrives is decoded to RGBA** (11 MB), a complete one to YUV (4 MB):
  the background is painted by `data-picture`, set by the `onload` of its preload.
- 962 of the 1,278 displayed elements were EQ rows, of which one was in view. Elements in
  the page: 6,315 -> 2,961. A password manager calls back for each of them at every load.
- Chrome gives freed malloc pages back once a minute, beginning a minute after the start, and only
  in view. A page hidden before that keeps about 12 MB more. The page cannot ask for it.
- **CPU:** microphone to output without any of our code takes 33 Minstr/s (2.5%) in a hidden tab, with a
  worklet that copies 36 (2.9%). The DSP is about 30, the graph's nodes 5. The way around the
  effects and the parked file player are connected only while used (-3 Minstr/s).
- Tried without gain, not kept: `opt-level = "z"` or "s" for the UI crates (10% smaller module, same
  memory), compiling the module from bytes, a collection some time after the start.
- What an attached debugger measures (`memory-infra` over CDP) has its copies in it: use
  `--flag=--trace-config-file=...` with `--trace-startup-format=json` instead.
