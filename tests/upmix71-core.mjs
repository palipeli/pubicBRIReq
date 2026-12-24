#!/usr/bin/env node
// upmix71 WASM core oracle test: instantiate vendor/upmix71/upmix71.wasm
// (partitioned overlap-save over real FFTs, ABI 5: 8x8 routing, C+SUB, snap-init gains) in
// Node, run deterministic blocks, compare against an independent
// DIRECT-convolution JS reference of the same documented math
// (routing -> ring delays -> dezippered/snap gains -> per-path FIR -> preamp).
// Run: node tests/upmix71-core.mjs
import { readFileSync } from "node:fs";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";

const ROOT = join(dirname(fileURLToPath(import.meta.url)), "..");
const SR = 48000, SPK = 8, SLOTS = 8, PATHS = 16, PART = 128, MAXTAPS = 65536;
let TAPS = 1024;
const f32 = Math.fround;

let seed = 424242;
const rnd = () => { seed = (seed * 1103515245 + 12345) & 0x7fffffff; return seed / 0x40000000 - 1; };

// --- synthetic IRs: decaying noise + sparse peaks, per path ---
let irs = new Float32Array(PATHS * TAPS);
for (let p = 0; p < PATHS; p++) {
  for (let k = 0; k < TAPS; k++) irs[p * TAPS + k] = rnd() * Math.exp(-k / 300) * 0.35;
  irs[p * TAPS + ((p * 37) % 200)] += 0.8 - 0.03 * p;
}
function regenIrs(taps, decay) {
  TAPS = taps;
  irs = new Float32Array(PATHS * TAPS);
  let sd = 99991;
  const r2 = () => { sd = (sd * 1103515245 + 12345) & 0x7fffffff; return sd / 0x40000000 - 1; };
  for (let p = 0; p < PATHS; p++) {
    for (let k = 0; k < TAPS; k++) irs[p * TAPS + k] = r2() * Math.exp(-k / decay) * 0.35;
    irs[p * TAPS + ((p * 37) % 200)] += 0.8 - 0.03 * p;
  }
}

// ABI4 params: 0..63 matrix [spk][slot], 64..71 gains, 72..79 delays,
// 80 preamp, 81 exact flag, 82 taps, 83..90 frac delays, 91..95 LFE LP.
function lpCoeffs120(fs) {
  const w0 = 2 * Math.PI * 120 / fs, cosW = Math.cos(w0), alpha = Math.sin(w0) / (2 * 0.7071);
  const a0 = 1 + alpha;
  return [(1 - cosW) / 2 / a0, (1 - cosW) / a0, (1 - cosW) / 2 / a0, -2 * cosW / a0, (1 - alpha) / a0];
}
function makeParams(matrix64, { exact = 0, preamp = 0.50119, delays = [0, 0, 0, 0, 0, 0, 10, 10], fracs = [0, 0, 0, 0, 0, 0, 0, 0], lp = false } = {}) {
  const p = new Float32Array(128);
  p.set(matrix64.subarray(0, 64), 0);
  for (let s = 0; s < 8; s++) { p[64 + s] = 1; p[72 + s] = delays[s]; p[83 + s] = fracs[s]; }
  p[80] = preamp; p[81] = exact; p[82] = TAPS;
  if (lp) lpCoeffs120(SR).forEach((c, i) => { p[91 + i] = c; });
  return p;
}
function stereoMatrix(coeffs16) {
  const m = new Float32Array(64);
  coeffs16.forEach((c, s) => { m[s * 8] = c[0]; m[s * 8 + 1] = c[1]; });
  return m;
}

// --- direct-convolution oracle (no FFT anywhere) ---
function makeOracle(params) {
  const dz = 1 - Math.exp(-1 / (0.010 * SR));
  const exact = params[81] > 0.5;
  const hist = Array.from({ length: SPK }, () => []);
  // Snap-init semantics (reset/load_ir): currents start AT targets.
  const cur = Float64Array.from(params.subarray(64, 72));
  let curPre = params[80];
  let t = 0;
  let lpx1 = 0, lpx2 = 0, lpy1 = 0, lpy2 = 0;
  const [lb0, lb1, lb2, la1, la2] = params.subarray(91, 96);
  return function block(inSlots) { // inSlots: 8 Float32Arrays (len = block)
    const len = inSlots[0].length;
    const outL = [], outR = [];
    for (let i = 0; i < len; i++, t++) {
      if (exact) curPre = params[80];
      else curPre += dz * (params[80] - curPre);
      for (let s = 0; s < SPK; s++) {
        if (exact) cur[s] = params[64 + s];
        else cur[s] += dz * (params[64 + s] - cur[s]);
        let sig = 0;
        for (let c = 0; c < SLOTS; c++) sig += inSlots[c][i] * params[s * 8 + c];
        if (s === 3) {
          const lp = lb0 * sig + lb1 * lpx1 + lb2 * lpx2 - la1 * lpy1 - la2 * lpy2;
          lpx2 = lpx1; lpx1 = sig; lpy2 = lpy1; lpy1 = lp;
          sig = lp;
        }
        hist[s].push(f32(sig * cur[s]));
      }
      let accL = 0, accR = 0;
      for (let s = 0; s < SPK; s++) {
        const delayF = params[72 + s] + params[83 + s];
        for (let ear = 0; ear < 2; ear++) {
          const hbase = (s * 2 + ear) * TAPS;
          let sum = 0;
          const h = hist[s];
          for (let k = 0; k < TAPS; k++) {
            const pos = t - delayF - k;
            const idx = Math.floor(pos);
            if (idx < 0) break;
            const f = pos - idx;
            const v = f > 0 && idx + 1 < h.length ? h[idx] * (1 - f) + h[idx + 1] * f : h[idx];
            sum += v * irs[hbase + k];
          }
          if (ear === 0) accL += sum; else accR += sum;
        }
      }
      outL.push(accL * curPre);
      outR.push(accR * curPre);
    }
    return [Float64Array.from(outL), Float64Array.from(outR)];
  };
}

// --- wasm instance (contract mirrors processor JS; ABI 5) ---
// NOTE: ir_reserve can grow WASM memory and detach cached views, so every
// memory access below fetches a fresh Float32Array over the live buffer.
const memOf = (inst) => new Float32Array(inst.ex.memory.buffer);
async function makeInstance(relPath) {
  const bytes = readFileSync(join(ROOT, relPath));
  const { instance } = await WebAssembly.instantiate(bytes, {});
  const ex = instance.exports;
  if (ex.abi_version() !== 5) throw new Error(`ABI version mismatch (expected 5) in ${relPath}`);
  return { ex, part: ex.partition_size() };
}
function uploadIrs(inst) {
  const ptr = inst.ex.ir_reserve(PATHS * TAPS);
  if (!ptr) throw new Error("ir_reserve returned null");
  new Float32Array(inst.ex.memory.buffer, ptr, PATHS * TAPS).set(irs);
}
const inst128 = await makeInstance("vendor/upmix71/upmix71-128simd.wasm");
const ex = inst128.ex;
uploadIrs(inst128);

function runWasm(params, blocks) {
  ex.init(SR);
  memOf(inst128).set(params, ex.params_ptr() / 4);
  ex.load_ir(); // builds spectra + resets streaming state (snap-init)
  const st = ex.staging_ptr() / 4, mf = ex.max_frames();
  const oracle = makeOracle(params);
  let maxAbs = 0, sumSqErr = 0, sumSqRef = 0;
  for (const inSlots of blocks) {
    const mem32 = memOf(inst128);
    const n = inSlots[0].length;
    for (let c = 0; c < SLOTS; c++) mem32.set(inSlots[c], st + c * mf);
    ex.process(ex.staging_ptr(), ex.staging_ptr() + 8 * mf * 4, ex.staging_ptr() + 9 * mf * 4, n);
    const gotL = mem32.subarray(st + 8 * mf, st + 8 * mf + n);
    const gotR = mem32.subarray(st + 9 * mf, st + 9 * mf + n);
    const [refL, refR] = oracle(inSlots);
    const exact = params[81] > 0.5;
    for (let i = 0; i < n; i++) {
      for (const [g, r] of [[gotL[i], refL[i]], [gotR[i], refR[i]]]) {
        maxAbs = Math.max(maxAbs, Math.abs(g - r));
        sumSqErr += (g - r) ** 2; sumSqRef += r ** 2;
      }
    }
    void exact;
  }
  return { maxAbs, relDb: 10 * Math.log10(Math.max(sumSqErr, 1e-30) / Math.max(sumSqRef, 1e-30)) };
}

function stereoBlocks() {
  let s2 = 987654321;
  const r2 = () => { s2 = (s2 * 1103515245 + 12345) & 0x7fffffff; return s2 / 0x40000000 - 1; };
  const blocks = [];
  for (let b = 0; b < 20; b++) {
    const slots = Array.from({ length: SLOTS }, () => new Float32Array(PART));
    for (let i = 0; i < PART; i++) {
      const mode = Math.floor(b / 5);
      if (mode === 0) { slots[0][i] = slots[1][i] = r2() * 0.4; }
      else if (mode === 1) slots[0][i] = r2() * 0.4;
      else if (mode === 2) slots[1][i] = r2() * 0.4;
      else { slots[0][i] = r2() * 0.4; slots[1][i] = r2() * 0.4; }
    }
    blocks.push(slots);
  }
  return blocks;
}

function mcBlocks() {
  // True-7.1 pattern: each slot solo in rotation + all-slots noise.
  let s3 = 13579;
  const r3 = () => { s3 = (s3 * 1103515245 + 12345) & 0x7fffffff; return s3 / 0x40000000 - 1; };
  const blocks = [];
  for (let b = 0; b < 16; b++) {
    const slots = Array.from({ length: SLOTS }, () => new Float32Array(PART));
    for (let i = 0; i < PART; i++) {
      if (b < 8) slots[b][i] = r3() * 0.4;
      else for (let c = 0; c < SLOTS; c++) slots[c][i] = r3() * 0.3;
    }
    blocks.push(slots);
  }
  return blocks;
}

// Upstream e_apo_config_creation factors (adj B 0.6237 / A 0.8128, 2dp).
const COEFFS_B = [[0.62,0],[0,0.62],[0.44,0.44],[0,0],[0.44,-0.44],[-0.44,0.44],[0.31,-0.31],[-0.31,0.31]];
const COEFFS_A = [[0.41,0],[0,0.41],[0.16,0.16],[0,0],[0.24,0],[0,0.24],[0.24,0],[0,0.24]];
// True 7.1: identity slots, C row gets C+SUB (slots 2,3).
const TRUE71 = new Float32Array(64);
for (const s of [0, 1, 4, 5, 6, 7]) TRUE71[s * 8 + s] = 1;
TRUE71[2 * 8 + 2] = 1; TRUE71[2 * 8 + 3] = 1;
// Enhanced LFE variants: upmix mono row [0.5,0.5]; true71 SUB->LFE row.
const COEFFS_B_LFE = COEFFS_B.map((c) => [...c]); COEFFS_B_LFE[3] = [0.5, 0.5];
const TRUE71_LFE = new Float32Array(64);
for (const s of [0, 1, 4, 5, 6, 7]) TRUE71_LFE[s * 8 + s] = 1;
TRUE71_LFE[2 * 8 + 2] = 1; TRUE71_LFE[3 * 8 + 3] = 1;
// Downmix: FL row slots 0,2,3,4,6 ; FR row slots 1,2,3,5,7 (0.707).
const DOWNMIX = new Float32Array(64);
for (const c of [2, 3, 4, 6]) DOWNMIX[0 * 8 + c] = 0.707;
for (const c of [2, 3, 5, 7]) DOWNMIX[1 * 8 + c] = 0.707;
DOWNMIX[0] = 1; DOWNMIX[1 * 8 + 1] = 1;

let fail = 0;
const cases = [
  ["Method B (enhanced)", makeParams(stereoMatrix(COEFFS_B)), stereoBlocks()],
  ["Method A (enhanced)", makeParams(stereoMatrix(COEFFS_A)), stereoBlocks()],
  ["Method B (exact)", makeParams(stereoMatrix(COEFFS_B), { exact: 1 }), stereoBlocks()],
  ["True7.1 C+SUB (exact)", makeParams(TRUE71, { exact: 1, delays: [0, 0, 0, 0, 0, 0, 0, 0] }), mcBlocks()],
  ["Downmix71 (exact)", makeParams(DOWNMIX, { exact: 1, delays: [0, 0, 0, 0, 0, 0, 0, 0] }), mcBlocks()],
  ["Method B frac-delay (exact)", makeParams(stereoMatrix(COEFFS_B), { exact: 1, delays: [0, 0, 0, 0, 3, 3, 10, 10], fracs: [0, 0, 0, 0, 0.5, 0.5, 0.25, 0.75] }), stereoBlocks()],
  ["Enhanced LFE upmix LP (exact-flag)", makeParams(stereoMatrix(COEFFS_B_LFE), { exact: 1, lp: true }), stereoBlocks()],
  ["True7.1 SUB->LFE LP (exact-flag)", makeParams(TRUE71_LFE, { exact: 1, delays: [0, 0, 0, 0, 0, 0, 0, 0], lp: true }), mcBlocks()],
];
for (const [label, params, blocks] of cases) {
  const { maxAbs, relDb } = runWasm(params, blocks);
  const ok = maxAbs < 5e-4 && relDb < -90;
  console.log(`${label}: maxAbs=${maxAbs.toExponential(2)} residual=${relDb.toFixed(1)} dB rel ${ok ? "PASS" : "FAIL"}`);
  if (!ok) fail++;
}
// Long-tail pruning case: 8192 taps decaying fast — partitions past the
// -90 dB threshold are pruned in-core; residual must stay inaudible.
regenIrs(8192, 500);
uploadIrs(inst128);
{
  const { maxAbs, relDb } = runWasm(makeParams(stereoMatrix(COEFFS_B), { exact: 1 }), stereoBlocks());
  const ok = maxAbs < 5e-4 && relDb < -90;
  console.log(`Long-tail pruning (8192 taps): maxAbs=${maxAbs.toExponential(2)} residual=${relDb.toFixed(1)} dB rel ${ok ? "PASS" : "FAIL"}`);
  if (!ok) fail++;
}
// Efficient 512-partition variant: same math, 512-sample block latency
// (output queue). Compare collected output shifted by the latency.
{
  regenIrs(1024, 300);
  const inst = await makeInstance("vendor/upmix71/upmix71-512.wasm");
  if (inst.part !== 512) throw new Error(`expected partition 512, got ${inst.part}`);
  uploadIrs(inst);
  const params = makeParams(stereoMatrix(COEFFS_B), { exact: 1 });
  inst.ex.init(SR);
  memOf(inst).set(params, inst.ex.params_ptr() / 4);
  inst.ex.load_ir();
  const oracle = makeOracle(params);
  const st = inst.ex.staging_ptr() / 4, mf = inst.ex.max_frames();
  const blocks = mcBlocks512();
  const gotL = [], gotR = [], refL = [], refR = [];
  for (const inSlots of blocks) {
    const mem32 = memOf(inst);
    const n = inSlots[0].length;
    for (let c = 0; c < SLOTS; c++) mem32.set(inSlots[c], st + c * mf);
    inst.ex.process(inst.ex.staging_ptr(), inst.ex.staging_ptr() + 8 * mf * 4, inst.ex.staging_ptr() + 9 * mf * 4, n);
    gotL.push(...mem32.subarray(st + 8 * mf, st + 8 * mf + n));
    gotR.push(...mem32.subarray(st + 9 * mf, st + 9 * mf + n));
    const [a, b] = oracle(inSlots);
    refL.push(...a); refR.push(...b);
  }
  // Block-fed (512/call) streams align sample-for-sample: the queue drains
  // each completed block in the same call. (At 128-quantum worklet feeding
  // the same stream presents with a 512-sample timeline delay instead.)
  let maxAbs = 0, se = 0, sr = 0;
  for (let i = 0; i < gotL.length; i++) {
    for (const [g, r] of [[gotL[i], refL[i]], [gotR[i], refR[i]]]) {
      maxAbs = Math.max(maxAbs, Math.abs(g - r)); se += (g - r) ** 2; sr += r ** 2;
    }
  }
  const relDb = 10 * Math.log10(Math.max(se, 1e-30) / Math.max(sr, 1e-30));
  const ok = maxAbs < 5e-4 && relDb < -90;
  console.log(`512-partition efficient variant: maxAbs=${maxAbs.toExponential(2)} residual=${relDb.toFixed(1)} dB rel ${ok ? "PASS" : "FAIL"}`);
  if (!ok) fail++;
}
function mcBlocks512() {
  let s4 = 86420;
  const r4 = () => { s4 = (s4 * 1103515245 + 12345) & 0x7fffffff; return s4 / 0x40000000 - 1; };
  const blocks = [];
  for (let b = 0; b < 12; b++) {
    const slots = Array.from({ length: SLOTS }, () => new Float32Array(512));
    for (let i = 0; i < 512; i++) { slots[0][i] = r4() * 0.4; slots[1][i] = r4() * 0.4; }
    blocks.push(slots);
  }
  return blocks;
}
process.exit(fail ? 1 : 0);
