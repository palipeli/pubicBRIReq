# MyBRIR

<p align="center">
  <a href="LICENSE"><img src="https://img.shields.io/badge/license-AGPL--3.0-blue.svg" alt="License: AGPL-3.0"></a>
  <img src="https://img.shields.io/badge/version-2.6.1-blue.svg" alt="Version 2.6.1">
  <img src="https://img.shields.io/badge/build-cargo%20%2B%20trunk-dea584.svg" alt="Build: cargo + trunk (Rust/WASM cores ship prebuilt in vendor/)">
  <img src="https://img.shields.io/badge/core-Rust%20%E2%86%92%20WASM-dea584.svg" alt="Rust/WASM engine core">
  <img src="https://img.shields.io/badge/DSP-BRIQ%20Rust%2FWASM-dea584.svg" alt="BRIQ Rust/WASM DSP">
  <img src="https://img.shields.io/badge/data-ASH%20Toolset-orange.svg" alt="ASH-Toolset data">
</p>

<p align="center"><strong>Measure it. Synthesize it. Blind-test it.</strong><br>
A single browser page with no runtime dependencies that calibrates your headphones against speaker targets, synthesizes 4ch binaural BRIRs from real room/HRTF data, routes and records live audio, and runs loudness-matched MUSHRA listening tests.<br>
<strong>Built on a high-performance Rust → WebAssembly engine</strong>: BRIQ DSP processes the audio in real time, and the BRIR synthesis, analyzer, graph, recorder and panels are Rust too.</p>

<p align="center">
  <img src="media/readme/graph.webp" alt="Analyzer graph: left and right response with preset and BRIR against the Olive speaker target with its ±2.5 dB bounds band, EQ nodes, and the playback spectrum behind them" width="100%">
</p>
<p align="center"><em>Live at <a href="https://dsp.kamikami.eu">dsp.kamikami.eu</a> — the analyzer above: headphones + preset + BRIR in one graph, target bounds band shaded, playback spectrum running.</em></p>

<h2 id="spatial">New: spatial audio on your headphones</h2>

**Play object-based surround mixes in a real room, right in the browser.** MyBRIR decodes E-AC-3 JOC object audio, places every sound on up to 24 virtual speakers around and above you, and renders them for your headphones.

<p align="center">
  <img src="media/readme/spatial.webp" alt="Spatial tab: twelve virtual speakers in a 7.1.4 layout around a measurement head, with the moving audio objects shown as coloured dots and a playlist with cover art beside it" width="100%">
</p>

- **Hear it in a room you choose:** build the speakers from any of the 199 measured spaces and your listener, not from one fixed virtual room. Without a room, it plays over the listener's plain HRIRs.
- **See the mix move:** objects travel through the speaker space in step with the sound. Drag to look around; solo, mute or level every speaker.
- **Your EQ and effects included:** the headphone correction you already use applies here too, and live routing keeps running with its own BRIR.
- **13 layouts from stereo to 9.1.6 and 22.2**, with playlists, cover art, and lossless recording of the binaural result.
- **Local and free:** Rust/WASM SIMD in the page. Nothing is installed or uploaded, and the renderer is loaded only once you use it.

<p align="center">
  <img src="media/readme/spatial-details.webp" alt="Spatial tab with the renderer settings and details open: level bars with solo and mute for all twelve speakers, track information and decoder statistics" width="100%">
</p>

Open the **Spatial** tab and import an `.ec3`, `.m4a` or `.mp4` file with E-AC-3 JOC audio. More in [Spatial player](#spatial-player).

## What's new in 2.6.1

- **The app is the same as in 2.6.0.** This release corrects its memory figures and fixes one of the tests.
- **Memory in the background:** with live input, a hidden tab settles at about 90 MB after two minutes, when Chrome has tidied up; 2.5.1 settled at about 84 MB. The figures of 2.6.0 were taken too early.
- **Tip for less memory:** open the app on the **Live** tab, or switch to it and reload once. The EQ panel is then never drawn, and the hidden tab settles at about 82 MB (Apple M1, headless Chromium).

From 2.6.0:

- **13 speaker layouts in the Spatial player:** 9.1.6, 9.1.4, 22.2, 7.1.6 and others join 7.1.4, each with its own generated room set. The room view, level bars and solo/mute buttons show the speakers of the chosen layout. A room set from an earlier version has to be generated once more; until then the listener's plain HRIRs play.
- **Tabs where they belong:** Files/Room, EQ/Surround and Player/Renderer sit in the head of their panel, and the graph's panels stay open. On narrow windows they work as before.
- **Lighter live input:** with a BRIR, EQ and the limiter, 4.8% instead of 5.9% of one core in the background and 8.7% instead of 10.9% with the graph open. The tab holds about 6 MB more, because the EQ panel is always there (Apple M1, headless Chromium).
- **Less work in the audio core:** new SIMD code for the EQ, the BRIR and the limiter. The core shrinks from 729 to 221 KB, and the sound stays the same.
- **Fixed:** in browsers with small audio blocks, changing the Tilt EQ no longer clicks.

From 2.5.1:

- **Generating a BRIR no longer leaves the memory full:** with live input running and a 34 MB personal HRTF, the tab is back at about 90 MB 40 seconds after generating, instead of 215 MB. That is less than before the generation, and made for laptops with 8 GB (Apple M1, headless Chromium).
- **WebGPU stays on and gives its memory back** when a generation is done.
- **Quick edits stay quick for 20 seconds** after the last one, instead of two minutes. After that, the next one takes about half a second.
- The BRIRs are bit-identical to 2.5.0.

From 2.5.0:

- **The whole app now runs in Rust:** 27 JavaScript files are gone. Two small ones remain, which the browser needs to start workers and audio processors.
- **Lighter to load:** 8 requests and 4.1 MB at the start instead of 34 and 6.5 MB.
- **Less memory:** 78 instead of 95 MB once loaded, 108 instead of 151 MB for live input through Virtual Surround, 364 instead of 441 MB after generating three BRIRs. Live input takes the same CPU as before, about 7% less through Virtual Surround (Apple M1, headless Chromium).
- **Your own room file stays in use:** every generation uses an uploaded room, also after a reload, until you unload it or choose a room from the catalog.
- **Simplify gives different filters than before:** rejected attempts no longer change the bands it is working on.

From 2.4.1:

- **A personal HRTF no longer fills the memory:** with a 34 MB SOFA file, a click in the Room panel after a reload took the tab to over 400 MB. Now looking at the panel loads nothing (108 MB); the file is read when you change a Room setting or generate.
- **Reading a SOFA file takes about half the memory,** and after a generation the tab is back near 210 MB in 16 seconds; it used to stay near 300 MB for two minutes. Quick edits stay quick (Apple M1, headless Chromium).

From 2.4.0:

- **Lighter live input:** with a BRIR and EQ, the tab settles at about 87 MB instead of 116 MB, and needs 8.5% of one core instead of 12.3% with the graph open, 5.4% instead of 6.4% in the background (Apple M1, headless Chromium).
- **Less delay:** the BRIR convolver runs in step with the audio buffer and adds no latency of its own. From microphone to output: 34–41 ms instead of 46 ms on Interactive, 50 ms instead of 68 ms on Balanced, 68 ms instead of 92 ms on Playback.
- **Meters and spectrum slow to 2 fps while another window is in use**, and return to your setting with the focus.
- **Tracks load when you play them**, not at every start. The built-in room catalog no longer downloads again at every start either; the Sync button still does it.
- **The Spatial player gains too:** 169 MB instead of 254 MB while playing, with slightly less CPU.

From 2.3.2:

- **Memory comes back after generating BRIRs:** the first generation engine was kept until the page was reloaded. After three BRIRs and a Spatial speaker set, the idle tab now holds 175–190 MB instead of 278 MB, and 270 MB instead of 339 MB while the Spatial player runs (Apple M1, headless Chromium).

From 2.3.1:

- **Spatial player and renderer** for object audio, shown above. Compared with its first development build it needs about half the CPU (30% → 17% of one core, Apple M1, headless Chromium).
- **Record the Spatial player:** the recorder on the Live tab can also capture its binaural sound.
- **BRIR edits are near-instant:** after a generation, changing a target, gain or calibration factor takes 1–3 ms instead of 5–10 ms, and a changed setting is generated in the background before you press Generate. Ported from **tempora**'s work.
- **Live input costs the same as before:** no more CPU than 2.2.2.

From 2.2.2:

- **No more intro tour:** the app opens straight into the analyzer.
- **WebGPU starts only for BRIR generation**, not at every start: about 10 MB less while listening with a BRIR and EQ (155 → 144 MB, Apple M1, headless Chromium).

From 2.2.1:

- **A saved personal SOFA no longer loads at every start:** with a 34 MB file, the tab needs 157 MB after a reload instead of 421 MB (Apple M1, headless Chromium). It loads when the Room, Surround or MUSHRA panel or a generation needs it.

From 2.2.0:

- **Memory stays flat while you adjust things:** each rebuild of the audio chain used to leave a copy of the BRIR behind. After 120 adjustments with a long BRIR, the tab now holds 230 MB instead of 496 MB (Apple M1, headless Chromium).
- **Room and listener data load on first use**, not at every start.
- **Undo keeps every BRIR:** older undo steps no longer lose theirs after a reload.
- **MesloLGS NF** is the font of the whole interface.

From 2.1.2:

- **Curve and target controls inside the graph:** they sit just above the frequency axis and stay available while the EQ or Surround panel is open.

From 2.1.1:

- **Lighter in daily use:** with live routing running, the app needs about 70% less CPU time with the graph open, 40% less on the Live tab and 30% less in the background than the previous build (cycles per second, Apple M1, headless Chromium).
- **BRIQ DSP is about twice as fast** as before on EQ and convolution, with output still matching the reference at −124.7 dB.
- **Playback spectrum you can set:** 5–60 fps and 3–24 bands per octave, next to the Playback button. The meters follow the same rate.
- **Live status at a glance:** the Live dot blinks green while processing, red while recording and yellow when the audio output is stuck; a stuck output now recovers in about 1 s.

Earlier versions are described in the [releases](https://github.com/palipeli/pubicBRIReq/releases).

<h2 id="performance">Performance</h2>

<p align="center">
  <img src="media/readme/perf-vs-ash-toolset.png" alt="Bar chart: time per BRIR for upstream ASH-Toolset (Python) and MyBRIR (Rust/WASM with WebGPU) with the same listener and settings. MyBRIR is 34× faster at low resolution, 78× at medium, 95× at high, 70× on the long room and 39× on the 5-sector studio" width="100%">
</p>

- **34–95× faster than upstream ASH-Toolset**, with the same listener (SADIE-KEMAR), rooms, settings and machine:

  | Configuration | ASH-Toolset | MyBRIR, WebGPU | MyBRIR, CPU only |
  |---|---|---|---|
  | AS-043, low resolution | 1.97 s | 58 ms (**34×**) | 75 ms (26×) |
  | AS-043, medium | 4.84 s | 62 ms (**78×**) | 110 ms (44×) |
  | AS-043, high | 6.01 s | 63 ms (**95×**) | 106 ms (56×) |
  | AS-003, long room | 4.40 s | 63 ms (**70×**) | 90 ms (49×) |
  | AS-015, 5-sector studio | 2.25 s | 57 ms (**39×**) | 76 ms (30×) |

  Upstream is the single-process Python reference. MyBRIR runs in headless Chromium on an Apple M1; medians of 5 warm runs, each rebuilding the HRIR grid and room.

<p align="center">
  <img src="media/readme/perf-briq-dsp.png" alt="Bar chart: time to render 5 seconds of stereo with EffeTune and with BRIQ DSP. BRIQ DSP is 2.2× faster on the full chain, 1.6× on the impulse response at latency 1024, 4.4× at latency 0, 2.3× on parametric EQ and 11.5× at engine start" width="100%">
</p>

- **BRIQ DSP vs EffeTune** (0.23.0, its SIMD WASM engine), same factory preset and reference BRIR, 5 s of stereo, medians of 15 runs: **2.2× faster on the full chain** (34 vs 74 ms), 2.3× on five 15-band PEQs (33 vs 74 ms), 1.6× on the latency-1024 IR (19 vs 30 ms), **4.4× on the zero-latency IR** (38 vs 169 ms) and **11× at engine start** (5.1 vs 58 ms), from a 0.7 MB WASM binary instead of 5.6 MB.
- **Reproduce:** `tests/readme-ash-bench.py`, `tests/readme-dsp-bench.py` and `tests/readme-charts.py`; `tests/tab-usage.py` measures the CPU and memory of the whole tab.
- **Parallel by design:** elevation-partitioned worker sessions; DF calibration tiled by direction across every worker; SOFA IRs sharded per worker; independent spectrum-shaping tasks round-robin so they overlap.
- **Accuracy is gated, not hand-waved:** the WASM core targets the upstream ASH-Toolset pipeline and is verified against the golden fixtures in `golden/` (−89 … −112 dB rel. RMS across spaces, resolutions and export rates; exact frame counts, crop and peaks).
- **Real-time playback** runs on BRIQ DSP (`native/briq`, SIMD128) in an AudioWorklet, verified against a frozen reference (gate ≤ −100 dB rel. RMS, measured −124.7 dB); load and conversion failures surface explicitly instead of silently falling back.

### Performance contributions

Much of the synthesis speed comes from contributions by **tempora** (the 1.0.0 optimization PR: FFT stack, linearity pipeline, memory and sharding), layered on top of the upstream-equivalent pipeline (accuracy stays gated against `golden/`):

- **Rust/WASM engine core** (`native/ash-core`): packed real FFT and planned convolution, per-section SOS/filtfilt, FFT-based reflective Gaussian smoothing, f64 cepstral min-phase design, parametric-EQ Levenberg–Marquardt with analytic Jacobian, BS.1770 loudness and log-grid spectra mapping.
- **High-performance FFT stack**: `rustfft`/`realfft` with SIMD128, a pruned L1-resident 256→65536 real FFT for DF work, and a minimax pow-to-dB approximation for the 118M-call dB sums.
- **Linearity decomposition** of DF calibration, post-peak and capture: per-worker room + LF/EQ bases precomputed once, exact SOS ring-down on 256-sample HRIRs, small-FFT EQ convolution, O(1) suffix-max tail peak scans.
- **Parallel scheduling**: direction-tiled DF calibration and post-peak over a replicated grid, sharded SOFA uploads, room sectors split by azimuth across workers, stateless shaping tasks round-robin.
- **Memory & lifecycle**: zero-copy direct-write WASM buffers, lazy grid allocation, up to 16 workers (cores − 1), 2 min idle pool teardown with active-session refcount, Float32 listener IR storage.
- **Shared memory and WebGPU** (`native/ash-host`, ported from tempora's `ui-redesign`): one main-thread engine builds the HRIR grid and room in shared WASM memory once the service worker has made the page cross-origin isolated (from the second load), and spectrum averaging and diffuse-field calibration run on WebGPU where an adapter exists, with a logged WASM fallback.
- **Deterministic cold start**: versioned scripts/WASM are served from a disk app-shell cache (Rust service worker precache on install + Cache Storage), catalog listeners/rooms from a parsed-dataset IndexedDB cache, and worker spawning overlaps dataset staging — so the first BRIR generation after a reload is as fast as a warm one regardless of CDN state, with no change to resident memory. The ash-core module also warms (fetch+compile, instance dropped) during listener load, and the prewarm pair spawns immediately instead of on idle.
- **Idle memory**: one-shot parsers and generation data are released instead of held — h5wasm is torn down after each SOFA parse (~30 MiB in heap snapshots), listener/room IRs are dropped to descriptors after synthesis and startup auto-load (reloaded from the parsed cache on demand), surround grid/BRIR-set data builds only on intent and drops on disable, the main-thread ash-core initializes lazily, the CTF reference matrix is unpinned once staged into workers, undo history keeps only the newest channel sets resident (older ones reload from their IDB blobs), and room sector data reloads on demand. Progress/meter DOM writes are throttled to ~10 fps so the main thread stays calm during generation and routing; the playback spectrum and the meters share one display rate (5–60 fps, 10 by default), and the spectrum draws only while audio plays on the graph, with 3 to 24 bands per octave.
- **Off the main thread**: spectrum shaping, room-band normalization, sub-BRIR alignment, CTF reference averaging and parametric fitting run in the worker pool; the full analyzer chain (including octave smoothing) is linked into the page's own module, so no separate core is loaded at start.

The briq-surround virtual-surround peak estimator (`computeUpmix71PeakDbFromIr`) was ported to the Rust/WASM core by **Shubham Mahajan** ([@imshubhamsocial](https://github.com/imshubhamsocial)), with an independent JS oracle test.

## Quick start

Serve the prebuilt tree (the Rust/WASM cores ship in `vendor/` — no install needed to run):

```sh
python3 -m http.server 8123
# open http://127.0.0.1:8123/index.html
```

Press play — the template track loads by itself. First visit needs internet (ASH datasets, cached in IndexedDB; the built-in ASH catalog ships inside the page's module and covers offline/catalog failures). To rebuild the cores yourself you need a Rust toolchain + trunk 0.22.3: `sh native/mybrir/build.sh` builds every core into `vendor/`, `sh native/ash-host/build.sh` builds the worker pool and WebGPU host, `sh native/ui-core/build.sh` builds the Leptos UI, and `sh native/sw-core/build.sh` regenerates `sw.js` (see `AGENTS.md`).

---

## Analyze & calibrate

Everything on one graph: compensated headphone response, DSP preset / Equalizer APO overlay, and 4ch true-stereo BRIR paths — played back live through the DSP chain.

- **One screen:** the rail switches **Graph / Live / Spatial / MUSHRA**; beside the graph, tabs in the head of the side panel switch **Files / Room**, those of the bottom panel **EQ / Surround**; the player bar (transport, meters, A/B, limiter) stays at the bottom. The layout follows tempora's `ui-redesign`; the theme follows the system.
- **Speaker targets** — Olive et al. (default), Olive trained/untrained, Floyd Toole, Harman, Toole Fig. 13(a), Raw flat, −1 dB/oct tilt — drawn dashed with a shaded **±2.5 dB bounds band**
- **Draw your EQ** right on the canvas (drag · Shift-drag = shelf · right-click node = filter type or delete · double-click or Delete = remove · wheel = Q · right-drag = pan), or let **Auto EQ** steer broad tonal balance into the bounds while preserving narrow detail
- **15-band PEQ workbench** + Effects (Volume, Tilt, Crossfeed, Stereo Blend, Balance), Summing for BRIR channels
- Four independent slots: compensated headphone FR · `.effetune_preset` · 4ch BRIR `.wav` · Equalizer APO `.txt`
- **BRIQ DSP** (`native/briq`, built to `vendor/briq/`) does realtime playback and MUSHRA renders
- **Playback spectrum** behind the curves, with its own frame rate and detail settings
- **Tracks** — add several under Files → Tracks; they stay in the browser after a reload. The title in the player bar is a track menu
- Export: DSP preset, APO `.txt` and 4ch BRIR WAV under Files → Save; graph PNG and CSV from the graph toolbar

## ASH binaural studio (Room drawer)

Synthesize your own 4ch BRIR in the browser, following upstream ASH-Toolset's `generate_integrated_brir` pipeline step for step.

<p align="center">
  <img src="media/readme/ash-studio.webp" alt="ASH binaural studio: room, listener and speaker map with the preview graph, beside the analyzer" width="100%">
</p>

- **199 acoustic spaces** + dummy heads / human HRTF listeners from the ASH catalog — or your own `.sofa` / custom room
- Per-speaker azimuth/elevation/gain, direct-sound gain, room target, driver-to-ear interaction, LF extension
- Pick the room from a searchable list (sortable by RT60), drag speakers on the map: every change of room, listener or setting generates the BRIR by itself and loads it straight into the analyzer; **Export IR** writes it as a 4ch WAV (24-bit / 32-bit float, up to 192 kHz)
- **‹ ›** beside Export IR go to the previous or next room of the same type
- Verified against the upstream fixtures in `golden/` (gated at ≤ −80 dB rel. RMS across spaces, resolutions and export rates; exact frame counts, crop and peaks)

## MUSHRA studio

ITU-R BS.1534-style blind testing, rendered and loudness-matched (BS.1770) in-page:

<p align="center">
  <img src="media/readme/mushra-deck.webp" alt="Blind MUSHRA deck: twelve shuffled stimuli A–L with 0–100 rating sliders" width="100%">
</p>

<p align="center">
  <img src="media/readme/mushra-results.webp" alt="MUSHRA reveal: ranked results with LUFS match gains, calibration and anchor checks, one-click apply of the highest rated" width="100%">
</p>

- Three test modes: **EQ variations**, **Room/Listener variations**, and the full **EQ × Room/Listener** factorial
- Hidden reference + ITU anchor in every deck; stimuli are shuffled, loudness-matched, rating-only (0–100)
- **Reveal & Analyze** ranks your scores, sanity-checks anchor/reference, and applies the winner to the analyzer in one click; export results as JSON

## Spatial player

Plays E-AC-3 JOC object audio (`.ec3`, `.m4a`, `.mp4`) over virtual speakers around you, in 13 layouts from 2.0 to 9.1.6 and 22.2 (7.1.4 by default), on the **Spatial** tab.

- **Speaker space:** drag to turn a room with a measurement head, the layout's speakers and the moving audio objects; solo, mute and level for every speaker.
- **Your room:** *Renderer → Generate* builds the layout's speakers from any room and listener of the Room drawer. Without one, the listener's plain HRIRs are used.
- **Your EQ and effects** apply after it, while live routing keeps its own BRIR.
- **Playlists** with cover art stay in the browser; nothing is uploaded.
- The decoder and renderer are Rust/WASM SIMD in a worker that exists only while a track is loaded.

## Live audio routing

**Route any app's audio through the full DSP chain in real time** and monitor the processed result on your DAC or headphones. macOS example: point the source app at **BlackHole 2ch**, pick it as input here, choose your DAC as output.

<p align="center">
  <img src="media/readme/live-tab.webp" alt="Live tab: input and output device selection, a FLAC recording in progress, engine details with latency, display rate and power settings" width="100%">
</p>

- **Arbitrary input → processed output:** any input device (virtual loopback, interface, mic) through your headphone preset, BRIR and surround stage, out to any output device (Chromium `setSinkId`), with gain, safety limiter and live meters.
- **Runs on BRIQ DSP** in an AudioWorklet: engine + total latency readout, **IR latency** override (0–1024 samples), and live `setParam` patching so preset tweaks never rebuild the graph.
- **Self-healing routing:** verified sink-rebind/resume ladder recovers automatically after unplug/replug or device changes, plus a manual **Reset audio output** for wedged OS streams.
- **Power-aware:** display rate, power saver, keep-awake and idle auto-suspend keep the always-on processing light.

### Recording

Press **Record** on the Live tab and pick what to capture:

- **Live input:** the raw signal of the selected input, before gain, BRIR and EQ, with or without live input running.
- **Spatial player:** its binaural sound, before volume, EQ and effects. Start it before or during playback; pauses are left out, and one file can span several tracks.

| Format | Options |
|---|---|
| FLAC | 24-bit (default), 16-bit |
| WAV | 32-bit float, 24-bit, 16-bit (switches to RF64 for very long takes) |
| MP3 | 320, 192, 128 kbps |
| Opus | 256, 128 kbps |
| Ogg Vorbis | quality 8, quality 5 |

- **Streams to disk:** a Rust/WASM encoder in its own worker writes to the browser's private file system, so long recordings do not fill memory. The file downloads when you stop, and **Save last recording** downloads it again.
- **Costs nothing when unused:** the encoder is loaded only while recording.
- **Bypasses the DSP:** recording a loopback input keeps the original audio even while you listen through EQ and BRIR.

---

## Reference files (`test_suite/`)

| File | Purpose |
|---|---|
| `BRIR_AS-043 … Flat….wav` | Reference 4ch BRIR (AS-043, +3.0 dB, Flat) validating synthesis/playback |
| `Michelle's RED tuning.effetune_preset` | Factory preset (Volume −5 dB → IR Reverb → PEQs → Balance) |
| `Truthear Zero_ RED Target - Headphones.com IEM DF.txt` | Example compensated DF measurement (480 pts) |
| `20 - 看花.flac` | Default playback template track (auto-loaded) |

<details>
<summary><strong>Project layout &amp; deeper notes</strong></summary>

```
index.html          All markup + CSS (theme tokens, panels) 
js/                 The only hand-written JavaScript: what the browser requires to be JS
  worker.js                   Boot of all workers (generation, recorder, spatial)
  worklet.js                  AudioWorklet processors around the WASM cores
native/             Rust workspace (cargo + trunk; built binaries land in vendor/)
  ash-core/                   Synthesis kernels + analyze_chain (extern "C" ABI)
  briq/                       Realtime DSP engine (AudioWorklet core)
  app-core/                   Analyzer adjuncts: parsers, exporters, undo/live/graph decisions, rkyv catalog/targets (linked into ui-core)
  ash-host/                   Generation orchestration, worker pool, shared memory, WebGPU (wasm-bindgen)
  ui-core/                    The page: state, files, analyzer, playback, live input, generation, MUSHRA, surround (src/app/), layout (tabs, drawers, popovers, room picker), Leptos panels (PEQ/APO, preset library, live), theme, graph renderer, playback spectrum + meters
  briq-surround/              7.1 upmix DSP + config params, 12-speaker fold
  spatial/                    Spatial player worker (media reader, playback)
  openjoc/                    patch and build of the E-AC-3 JOC decoder
  recorder/                   Recorder: streaming FLAC/WAV/MP3/Opus/Vorbis encoders, runs in a worker
  sw-core/                    Service worker (generates sw.js)
  mybrir/                     Umbrella build (all roles -> vendor/)
vendor/             Shipped WASM cores (SIMD128) + version stamps
sw.js               GENERATED by native/sw-core/build.sh — do not hand-edit
tests/              Gates: equivalence, briq/ash-core oracles, live-regression, r1/r2/r6/r7 audits, README benches
golden/             Upstream ASH golden BRIRs + expectations (see golden/README.md)
```

ASH details worth knowing: datasets are fetched from the pinned upstream commit
`8e36665…` (ASH-Toolset v4.2.2) and cached in IndexedDB; most hosted SOFAs need a
CORS proxy (Room → Advanced settings) or a local `.sofa` upload, and generation fails
closed with an explicit message if data can't be fetched. Defaults follow
upstream (direct gain +3.0 dB, ±30° ITU stereo) with local preferences for export
rate (48 kHz), room target (Flat) and spatial resolution (High). One documented
deviation: parametric-EQ calibration uses a Levenberg–Marquardt fit where
upstream's scipy run stops under-converged (≤2.2 dB worst-band — see
`golden/README.md`).

Compatibility: WebAudio required; use headphones for meaningful playback/MUSHRA
results. Number fields show OS-locale decimal separators while stored values
always use `.` — normal browser behaviour.

</details>

## Credits & License

ASH-Toolset synthesis follows upstream by Shanon Pearce; SOFA/HRTF data via
[sofacoustics.org](https://sofacoustics.org) and the ASH catalog labs; DSP
semantics from EffeTune; speaker targets after Olive, Toole/Floyd and Harman.
Performance optimization contributions by **tempora**.
Object-audio decoding by [OpenJOC](https://github.com/chyinan/OpenJOC) (Apache-2.0), with changes in `native/openjoc/openjoc.patch`.
briq-surround peak-estimator WASM port by **Shubham Mahajan** ([@imshubhamsocial](https://github.com/imshubhamsocial)).
Limiter after the compressor of Chromium's Blink (BSD, notice in `native/briq/src/limiter.rs`).
UI/theming adapted from [palipeli/pubicStaticBlog](https://github.com/palipeli/pubicStaticBlog).
Link-preview image: `media/social-card.png`.

MyBRIR is free software under the **GNU Affero General Public License v3.0** —
see [`LICENSE`](LICENSE). Third-party components retain their own licenses.
