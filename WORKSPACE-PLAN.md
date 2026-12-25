# Unified Rust workspace — phased spec (T8 spike output, 2026-12-25)

Status: SPEC ONLY. No code in this session. Each phase below is a separate
build session with its own baseline → change → gate-or-revert cycle
(PERF-DIRECTIVE.md). Owner decisions needed at Phase 4 (hosting headers)
and Phase 5 (Leptos) before those phases start.

## Current inventory (verified 2026-12-25)

| Crate | ABI | Vendor binary | Exports | Hosts |
|-------|-----|---------------|---------|-------|
| briq | 1 | vendor/briq/briq-simd.wasm (717 KB) | 22 | AudioWorklet (playback), main-thread compiler instance |
| ash-core | 2 | vendor/ash-core/ash-core-simd.wasm (1.79 MB incl. hdf5-pure) | 100 | ASH workers, main thread |
| upmix71-core | (own) | vendor/upmix71/*.wasm (2 variants) | 25 | worklet + synth |
| app-core | (own) | vendor/app-core/app-core.wasm (23 KB) | 10 | main thread |
| ui-core | — | vendor/ui-core/ (empty src/, stub) | 0 | — |

Shared today: rustfft/realfft/serde_json code duplicated across binaries;
each binary has its own linear memory + talc heap. Data paths that copy
through JS between cores: synthesis (ash-core) → IR prep (main-thread
ash-core) → briq staging; analyzer chain (JS calculation-engine.js) →
ash-core smoothing kernels.

## Goal / non-goals

Goal: one cargo workspace, one umbrella crate (`native/mybrir`) linking the
cores as feature-gated modules behind the EXISTING plain `extern "C"` ABI
(no wasm-bindgen on hot paths — measured leaner). Role builds via cargo
features (`worker`, `playback`, `main`) so workers don't carry playback
code and vice versa. Shared linear memory kills inter-core JS marshaling
and makes the deferred B5 `analyze_chain` port safe.

Non-goals: no UI rewrite (Phase 5 is a spike decision, not a commitment);
no SAB unless hosting gives COOP/COEP control (Phase 4 gate); no behavior
change — every phase must pass the existing numeric gates bit-for-bit
except explicitly-gated float reassociation (≤ −80 dB briq goldens,
≤ −100 dB equivalence, ash-core −80 dB rel RMS per AGENTS invariant 1).

## Phases

### Phase 0 — ABI freeze harness (no restructuring)
- Snapshot every export symbol per binary (`wasm-opt`/strings inventory)
  into tests/abi-inventory.txt; add a check to the gate suites that fails
  if an export disappears or changes signature.
- Gates: tests/briq.mjs, tests/briq-compiler.mjs, tests/ash-core.mjs,
  tests/ash-wasm.py, tests/equivalence.py, tests/live-regression.py,
  tests/upmix71-*.mjs — all green before Phase 1 starts.

### Phase 1 — cargo workspace, zero code motion
- `native/Cargo.toml` workspace; member crates keep their own lib.rs and
  build.sh outputs (vendor/ paths unchanged). Shared dependency versions
  pinned once (rustfft 6.4, realfft 3.5, serde_json 1, talc 5, wide 1.8).
- Verify: per-crate binaries byte-identical or gate-identical (hash diff
  recorded; compiler nondeterminism across workspace builds is acceptable
  only if all numeric gates pass at the same dB as baseline).
- Gates: full Phase 0 list + size report per binary.

### Phase 2 — umbrella crate, feature-gated roles (the real merge)
- `native/mybrir` with modules briq/ash/upmix/app behind features
  `role-playback` (briq + upmix71 worklet surface), `role-worker`
  (ash synthesis surface), `role-main` (compiler + analyzer + sofa/npy).
- Preserve every export name + ABI version per role binary; JS hosts keep
  loading by path, only the binary contents change. Namespace collisions
  (e.g. duplicate `alloc_bytes`/`init`/`abi_version` helpers) resolved by
  module-scoping internals; exported symbols stay flat.
- One talc heap per binary: audit `static mut` session state (ash SESS,
  briq engine) for cross-module interference.
- Gates: Phase 0 list + cold-start/instantiate timing + binary sizes
  (target: umbrella ≤ sum of parts − duplicated std/rustfft/serde).

### Phase 3 — shared-buffer data paths (B5 unlock)
- Synthesis → prepare_ir → briq staging coroutines stay in JS
  orchestration, but bulk buffers (IR channels, spectra windows) move
  within one linear memory per role pair where the host is the same
  instance; where roles differ (worker vs worklet), keep postMessage but
  note the copy explicitly — do not fake zero-copy across instances.
- Port `analyze_chain` (js/calculation-engine.js B5) only now, behind its
  existing oracle; gate: analyzer output ≤ −80 dB vs JS golden renders.
- Gates: ash golden suite byte/RMS gates unchanged, equivalence −100 dB.

### Phase 4 — SAB/COOP-COEP (owner-gated on hosting)
- Prerequisite: hosting where owner controls response headers
  (Cloudflare Pages/Netlify `_headers`), NOT GitHub Pages SW injection.
- Then: Atomics param patch (seqlock), shared analyzer tap ring (rtrb),
  shared DF grid across workers. All gated behind `crossOriginIsolated`
  with the current message path as the non-isolated fallback (explicit
  feature branch, not silent fallback).
- Gates: live-regression + worklet-param-patch + perf-idle on an isolated
  origin; Safari smoke (Safari lacks COEP credentialless).

### Phase 5 — UI spike decision (owner-gated, optional)
- Leptos CSR island on ONE panel (PEQ workbench) measuring bundle size,
  interaction latency, and build complexity; full rewrite only if the
  island shows a clear win. Canvas2D/IDB stay native-fast in JS —
  expected end state without the rewrite is ~4–6k lines of JS glue.

## Risks

- LTO/codegen-units=1 across a merged crate: compile times and possible
  inlining changes altering float rounding (gated per phase).
- talc single-heap: one module's leak/OOM now affects all roles.
- Symbol collisions on flat extern "C" surface (mitigation: Phase 0
  inventory + Phase 2 namespacing of internals only).
- WASM memory growth differences between roles (worker vs worklet
  detach handling in briq-processor.js assumes its own memory).

## Rollback

Per-crate build.sh + vendor outputs remain buildable until each phase's
gates pass; reverting a phase = restoring that phase's vendor binaries
and host loader paths. No phase touches tests/ baselines.
