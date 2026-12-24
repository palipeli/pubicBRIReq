# upmix71 benchmark (ABI 5 rustfft rewrite vs ABI 4 hand-rolled core)

Measured with `tests/upmix71-bench.mjs`: Node-instantiated WASM, same
deterministic IRs/params/streams for old (`tests/upmix71-baseline/`) and new
cores. Exact profile, 48 kHz, 128-frame quanta, median of 7×200-quantum
batches after warmup. Synthetic IRs use decay = taps/6 so partitions stay
active across the full tap length (stress case, not the core-test decay).
Headless numbers are a relative proxy only — owner Task Manager numbers are
the authority for real-device CPU (see AGENTS.md).

## Process time per 128-frame quantum (µs, % of one realtime core @48k)

| scenario | old128 | new128 scalar | new128 SIMD | old512 | new512 |
|----------|--------|---------------|-------------|--------|--------|
| 1024 taps, collapsed | 33.2 (1.25%) | 11.9 | 7.6 | 32.5 | 5.1 |
| 1024 taps, expanded B | 72.2 (2.71%) | 29.8 | 16.4 | 67.3 | 9.3 |
| 8192 taps, collapsed | 62.9 (2.36%) | 25.1 | 14.5 | 34.1 | 9.0 |
| 8192 taps, expanded B | 192.5 (7.22%) | 60.8 | 33.2 | 71.8 | 23.0 |
| 26424 taps, collapsed | 139.7 (5.24%) | 36.2 | 20.4 | 40.3 | 19.1 |
| 26424 taps, expanded B | 500.9 (18.78%) | 90.0 (3.38%) | 49.5 (1.86%) | 97.6 | 59.8 (2.24%) |

Speedups: new128-SIMD vs old128 = 4.4× (1024) → 5.8× (8192) → 10.1× (26424
expanded). new128-scalar (no-SIMD fallback) = 2.4–5.6×. new512 vs old512 =
1.6–7.2×.

## Memory / size / load

| metric | old128 / old512 | new |
|--------|-----------------|-----|
| wasm binary | 11.8 / 13.0 KB | 245 KB scalar, 616 KB SIMD |
| memory at instantiate | 17.25 / 17.19 MB (fixed statics) | **0.31 MB** |
| memory after load, 1024 taps | 17.25 MB | 1.06 MB |
| memory after load, 8192 taps | 17.25 MB | 3.88 MB (ladder) / 3.0 MB (512) |
| memory after load, 26424 taps | 17.25 MB | 11.9 MB (ladder) / 7.5 MB (512) |
| load_ir, 26424 taps | ~8.5 ms | ~13 ms ladder (per-stage FFT plans), ~8.5 ms 512 — one-time, not realtime |

The binary grows ~50× (rustfft); only the selected variant is fetched
(js/upmix71.js SIMD probe, briq-style). Memory is exact-sized per tap count instead
of fixed 65536-tap statics.

Silent-input quanta (Node probe, steady state; routed-silence counter minus
max speaker delay gates per-stage skips in both engines): worst case
(new512, 26424 taps, expanded) 59.4 -> 4.3 us; new128simd expanded 26424
48.3 -> 5.2 us; collapsed cases land at 3.3-4.3 us. Signal quanta unchanged.
Non-realtime prep exports (collapsed render bake, tail decorrelation,
direct-attenuation windows, symmetrize, neighbor blend, calib trims) added
under ABI 5; in-page prep set measured 3.4x faster than the JS originals
and bit-identical (`tests/upmix71-prep.mjs`).

## What changed

- rustfft/realfft real FFTs everywhere (plans + scratch preallocated at
  load; the JS rev/twiddle upload is gone)
- Per-ear spectral summation before inverse FFT: 2 inverse FFTs per block
  per stage instead of 16 complex FFTs
- PART=128 builds: multi-resolution ladder (briq-style stages 128→4096,
  zero added latency) — long-tail MACs ~10× fewer than uniform-128
- SIMD128 builds: `rustfft/wasm_simd` + v128 complex MAC; scalar fallback
  file retained for non-SIMD hosts
- Sparse routing (nonzero coeffs only), muted/collapsed speakers skip
  their FFTs, compact active-partition lists (same −90 dB pruning rule)
- Exact-size IR staging (`ir_reserve`) replaces the 4 MB padded upload

## Correctness gates at the time of these numbers

- `tests/upmix71-core.mjs` (direct-convolution oracle): all PASS,
  residual −121…−134 dB rel (gate −90 dB), incl. frac-delay, LFE LP,
  pruning, odd taps via AB file
- `tests/upmix71-ab.mjs` (frozen ABI4 baseline vs ABI5, identical
  streams): −131…−133 dB rel RMS on all pairs/scenarios (gate −100 dB),
  no NaNs. Bit-identical is impossible across FFT implementations;
  −131 dB is rounding-level equivalence.
- `tests/upmix71-wasm.py` (Playwright): PASS — WASM-vs-mirror −126.6 dB,
  oracle −133 dB, collapsed/efficient-512/localization sections green
- Host unit tests (`cargo test`): MAC vs scalar, impulse placement on
  ladder stage 0/1 and multi-tap, ladder shape, dezipper coefficient
