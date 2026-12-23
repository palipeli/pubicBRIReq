# briq benchmark

Measured with `tests/engine-benchmark.py` (headless Chromium, WASM SIMD
variants). Same script, same machine, same workload in both trees: the
factory preset + the AS-043 reference BRIR, 5 s stereo noise, 5-7 repetitions,
medians. Headless numbers are a proxy only - owner Task Manager numbers are
the authority for real-device CPU (see AGENTS.md).

## Results (5 s stereo render, ms)

| workload                  | briq  | reference engine |
|---------------------------|-------|------------------|
| full chain (8 effects)    | 59    | 57               |
| IR only, latency 1024     | 26.5  | 23.7             |
| IR only, latency 0        | 59    | 140              |
| PEQ only (4 x 15 bands)    | 58    | 61               |
| node create               | 4.5   | 47               |

Run-to-run variance on the full chain is +/-5 ms, so the realtime figures are
at parity; the zero-latency IR path is ~2.4x faster, PEQ is faster, and node
creation is ~10x faster.

## Whole-process CPU (tests/process-usage.py, 12 s playback, 3-run medians)

Same scenario (factory preset + reference BRIR, template track playing) in
both trees; headless Chromium so absolute values are inflated by software
rendering. Percentages are of one core.

| process            | briq  | reference engine |
|--------------------|-------|------------------|
| renderer (incl. AudioWorklet) | 28.2 | 29.1  |
| GPU                | 20.0  | 20.0             |
| browser + services | 0.4   | 0.5              |
| total              | 48.5  | 49.6             |

The realtime DSP thread itself is ~0.75% of a core (7687 quanta of 256 frames:
mean 40 us per 5.33 ms quantum, p99 81 us), measured from a DevTools trace.
Whole-process RSS in headless is too noisy to discriminate engines (both trees
swing 55-322 MB run to run); the engine-level figures below are deterministic.

## Size / memory / load

| metric                         | briq          | reference engine |
|--------------------------------|---------------|------------------|
| wasm binary (SIMD)             | 688 KB        | 5.6 MB           |
| wasm binary (scalar)           | 302 KB        | 5.1 MB           |
| wasm compile (SIMD)            | ~2 ms         | 13.9 ms          |
| memory at instantiate          | 0.38 MB       | 8 MB initial     |
| memory, full IR chain loaded   | 3.4 MB        | 8 MB + assets    |

Memory layout notes: 256 KB wasm stack, exact-sized IR staging reserved by the
host and released after the IR is copied into the convolver spectra, no
per-effect heap in `process()`.

## Correctness gates at the time of these numbers

- `tests/briq.mjs` (44 reference-engine golden cases, scalar + SIMD): all pass
  at <= -127 dB rel RMS, gate -80 dB.
- `tests/worklet-equivalence.py` (briq vs WebAudio mirror): -127.5 dB.
- `tests/worklet-param-patch.py` (in-place `setParam` patch): bit-identical
  after the 5 ms ramp on a stateless chain.
- `tests/equivalence.py` (mirror vs frozen baseline): bit-identical.
- `tests/live-regression.py`: 40/41, the one failure being the pre-existing
  live status-text race that also fails on the untouched baseline.

## Rejected optimizations (one-change-at-a-time log)

- Deeper FFT ladder (max block 8192 instead of 4096): IR render 26.5 -> 30.6 ms.
  Reverted.
- 4-deep software-pipelined PEQ band chain: 58.0 -> 58.7 ms (noise).
  Reverted; the 2-lane fast-path version is kept.

## 2026-12-23: in-place process, scratch reuse, direct channel routing

### Changes

- `process(in_ptr, out_ptr, frames)` processes directly in the output buffer
  instead of copying input to a stack `buf` and back:
  - skips the copy when `in_ptr == out_ptr` (worklet in-place call);
  - otherwise uses `ptr::copy` into the destination.
- `Engine` owns a reusable `Scratch` instead of zeroing/creating one per
  `process()`.
- Contiguous routed channels are processed directly in the buffer; only
  out-of-range pair remapping falls back to scratch.
- Worklet processor (`js/briq-processor.js`) caches 128-frame staging views and
  calls the core in-place; `js/briq-worklet.js` clears `port.onmessage` on
  `close()` (fixes +1 retained listener per DSP rebuild).
- Rebuilt WASM: SIMD 654,415 -> 654,831 bytes; scalar 271,190 -> 271,632 bytes.
  SHA256SUMS/VERSION updated.

### Benchmark method

Same-day baseline tree (`git archive` of HEAD before changes) vs final tree.

`tests/engine-benchmark.py --reps 9`, factory preset + reference BRIR, 5 s
stereo noise, OfflineAudioContext, medians:

| workload | baseline ms | final ms | delta |
|---|---|---|---|
| full chain (6 effects) | 58.6 | 57.6 | -1.7% |
| IR only, latency 1024 | 26.6 | 25.9 | -2.6% |
| IR only, latency 0 | 58.3 | 57.9 | -0.7% |
| PEQ only | 59.0 | 57.0 | -3.4% |
| node create full/ir/ir_l0/peq | 4.1/4.0/4.0/4.3 | 4.3/3.9/3.8/3.8 | noise |

`latencySamples=1024` (21.33 ms) unchanged. WASM memory after load unchanged
(6,225,920 B SIMD, 6,160,384 B scalar). (The older 86.8 ms full / 173 ms PEQ
capture was noisy: PEQ samples ranged 68.5–442 ms.)

`tests/briq-bench.mjs --reps 7 --quanta 2000` (Node, fresh 2x128 noise block
restored each quantum in both modes, alternating engine/mode order), median
µs/quantum:

| workload | SIMD base | SIMD final | Scalar base | Scalar final |
|---|---|---|---|---|
| full | 28.87 | 28.16 (-2.5%) | 36.27 | 35.85 (-1.2%) |
| PEQ | 6.09 | 5.98 | 6.14 | 6.03 |
| IR latency1024 | 11.27 | 11.13 | 19.09 | 18.96 |
| IR latency0 | 25.97 | 25.75 | 68.75 | 68.63 |

Separate vs in-place was within noise (<0.3 µs) once input restoration was
identical; the gain comes from eliminating the old double staging copy in
`process()` and per-op routed-channel gather/scatter copies.

### Correctness / memory

- `node tests/briq.mjs`: 44/44 pass (SIMD and scalar), residual ~-127 dB.
- `tests/worklet-equivalence.py`: PASS, -127.5 dB, latency 1024,
  quantum512 and mushraRender PASS.
- `tests/worklet-param-patch.py`: PASS.
- 30 DSP rebuilds with GC: `JSEventListeners` flat at 1069 after the close
  port-handler fix (was +1 per rebuild: 1070 -> 1100); JS heap and DOM nodes
  flat after warmup.

### Rejected in this round

- `IrOp` pre-delay modulo micro-optimization: no gain, reverted to original.
- Meter bar quantization, `will-change`, backdrop-filter removal/pseudo-element,
  CSSOM transform rule, `nodeValue`, canvas layer/hiding, meter FPS reduction:
  no measured gain or visual/behaviour risk; see `test_suite/OPTIMIZATION_REPORT.md`.
