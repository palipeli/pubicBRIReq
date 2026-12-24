# briq benchmark

Measured with `tests/engine-benchmark.py` (headless Chromium, WASM SIMD
variants). Same script, same machine, same workload in both trees: the
factory preset + the AS-043 reference BRIR, 5 s stereo noise, 5-7 repetitions,
medians. Headless numbers are a proxy only - owner Task Manager numbers are
the authority for real-device CPU (see AGENTS.md).

## Results (5 s stereo render, ms)

Rerun 2026-12-24 on the SIMD128-only tree (`tests/readme-dsp-bench.py`, 5 reps):

| workload                  | briq  | EffeTune reference engine |
|---------------------------|-------|---------------------------|
| full chain (factory preset) | 60.9 | 57.3                     |
| IR only, latency 1024     | 28.1  | 24.0                      |
| IR only, latency 0        | 52.3  | 138.9                     |
| PEQ only (4 x 15 bands)   | 60.2  | 57.3                      |
| node create               | 4.4   | 47.0                      |

The latency-0 head uses `wide::f32x4` with four accumulators (2026-12-24);
it was 59 ms before that change. Run-to-run variance is a few ms, so the
realtime full chain and PEQ are at parity (within 5-7%), the latency-1024
convolver is ~15% behind, the zero-latency IR path is ~2.7x faster, and node
creation is ~11x faster.

Silent-input renders (same harness, zero-filled source; silence fast paths
skip convolver stages whose retained windows are all zero and flush decayed
PEQ/tilt biquad state below 1e-12): full chain 59.6 -> ~19 ms, IR-only
26.2 -> ~10 ms, IR latency-0 57.6 -> ~11 ms per 5 s. Signal renders
unchanged. Direct `process()` quanta (Node): signal 28.1 us vs steady-state
silence 6.5 us. A chain-level quiescence early-out was measured and
rejected (~0.15 pt of one core; convolver ring/dry-delay drain makes it
risky for negligible gain).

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
| wasm binary (SIMD)             | 715 KB        | 5.6 MB           |
| wasm compile (SIMD)            | 0.9 ms        | 5.4 ms           |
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
