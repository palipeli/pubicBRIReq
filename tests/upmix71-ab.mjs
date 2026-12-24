#!/usr/bin/env node
// upmix71 old-vs-new A/B: frozen ABI4 baseline cores
// (tests/upmix71-baseline/) vs ABI5 vendor cores on identical deterministic
// IRs, params, and input streams. Gate: residual <= -100 dB rel RMS,
// maxAbs < 5e-4, no NaNs. Run: node tests/upmix71-ab.mjs
import { readFileSync } from "node:fs";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";

const ROOT = join(dirname(fileURLToPath(import.meta.url)), "..");
const SR = 48000, SPK = 8, SLOTS = 8, PATHS = 16, MAXTAPS = 65536;

function makeRng(seed) {
  let s = seed;
  return () => { s = (s * 1103515245 + 12345) & 0x7fffffff; return s / 0x40000000 - 1; };
}
function genIrs(taps, decay = 300, seed = 99991) {
  const rnd = makeRng(seed);
  const irs = new Float32Array(PATHS * taps);
  for (let p = 0; p < PATHS; p++) {
    for (let k = 0; k < taps; k++) irs[p * taps + k] = rnd() * Math.exp(-k / decay) * 0.35;
    irs[p * taps + ((p * 37) % Math.min(200, taps))] += 0.8 - 0.03 * p;
  }
  return irs;
}
function lpCoeffs120(fs) {
  const w0 = 2 * Math.PI * 120 / fs, cosW = Math.cos(w0), alpha = Math.sin(w0) / (2 * 0.7071);
  const a0 = 1 + alpha;
  return [(1 - cosW) / 2 / a0, (1 - cosW) / a0, (1 - cosW) / 2 / a0, -2 * cosW / a0, (1 - alpha) / a0];
}
function makeParams(matrix64, taps, { exact = 0, preamp = 0.50119, delays = [0,0,0,0,0,0,10,10], fracs = [0,0,0,0,0,0,0,0], lp = false } = {}) {
  const p = new Float32Array(128);
  p.set(matrix64.subarray(0, 64), 0);
  for (let s = 0; s < 8; s++) { p[64 + s] = 1; p[72 + s] = delays[s]; p[83 + s] = fracs[s]; }
  p[80] = preamp; p[81] = exact; p[82] = taps;
  if (lp) lpCoeffs120(SR).forEach((c, i) => { p[91 + i] = c; });
  return p;
}
function stereoMatrix(coeffs16) {
  const m = new Float32Array(64);
  coeffs16.forEach((c, s) => { m[s * 8] = c[0]; m[s * 8 + 1] = c[1]; });
  return m;
}
function noiseBlocks(nBlocks, blockN, seed, kind) {
  const rnd = makeRng(seed);
  const blocks = [];
  for (let b = 0; b < nBlocks; b++) {
    const slots = Array.from({ length: SLOTS }, () => new Float32Array(blockN));
    for (let i = 0; i < blockN; i++) {
      if (kind === "stereo") {
        const mode = Math.floor(b / 5);
        if (mode === 0) { slots[0][i] = slots[1][i] = rnd() * 0.4; }
        else if (mode === 1) slots[0][i] = rnd() * 0.4;
        else if (mode === 2) slots[1][i] = rnd() * 0.4;
        else { slots[0][i] = rnd() * 0.4; slots[1][i] = rnd() * 0.4; }
      } else {
        if (b < 8) slots[b][i] = rnd() * 0.4;
        else for (let c = 0; c < SLOTS; c++) slots[c][i] = rnd() * 0.3;
      }
    }
    blocks.push(slots);
  }
  return blocks;
}

async function makeInstance(relPath) {
  const bytes = readFileSync(join(ROOT, relPath));
  const { instance } = await WebAssembly.instantiate(bytes, {});
  const ex = instance.exports;
  return { ex, abi: ex.abi_version(), part: ex.partition_size() };
}
const memOf = (inst) => new Float32Array(inst.ex.memory.buffer);
function uploadIrAndParams(inst, irs, taps, params) {
  const ex = inst.ex;
  if (inst.abi >= 5) {
    const ptr = ex.ir_reserve(PATHS * taps);
    if (!ptr) throw new Error("ir_reserve null");
    new Float32Array(ex.memory.buffer, ptr, PATHS * taps).set(irs);
  } else {
    const memU = new Uint32Array(ex.memory.buffer);
    const fftN = ex.fft_n(); const bits = Math.log2(fftN);
    const rev = new Uint32Array(fftN), tw = new Float32Array(fftN);
    for (let i = 0; i < fftN; i++) { let r = 0, x = i; for (let b = 0; b < bits; b++) { r = (r << 1) | (x & 1); x >>= 1; } rev[i] = r; }
    for (let k = 0; k < fftN / 2; k++) { const a = -2 * Math.PI * k / fftN; tw[2 * k] = Math.cos(a); tw[2 * k + 1] = Math.sin(a); }
    memU.set(rev, ex.rev_ptr() / 4);
    memOf(inst).set(tw, ex.tw_ptr() / 4);
    const padded = new Float32Array(PATHS * MAXTAPS);
    for (let p = 0; p < PATHS; p++) padded.set(irs.subarray(p * taps, (p + 1) * taps), p * MAXTAPS);
    memOf(inst).set(padded, ex.irbuf_ptr() / 4);
  }
  ex.init(SR);
  memOf(inst).set(params, ex.params_ptr() / 4);
  ex.load_ir();
}
function runStream(inst, blocks) {
  const ex = inst.ex;
  const st = ex.staging_ptr() / 4, mf = ex.max_frames();
  const outL = [], outR = [];
  for (const slots of blocks) {
    const mem = memOf(inst);
    const n = slots[0].length;
    for (let c = 0; c < SLOTS; c++) mem.set(slots[c], st + c * mf);
    ex.process(ex.staging_ptr(), ex.staging_ptr() + 8 * mf * 4, ex.staging_ptr() + 9 * mf * 4, n);
    outL.push(...mem.subarray(st + 8 * mf, st + 8 * mf + n));
    outR.push(...mem.subarray(st + 9 * mf, st + 9 * mf + n));
  }
  return [outL, outR];
}
function compare(a, b) {
  let maxAbs = 0, se = 0, sr = 0, nan = false;
  for (let ch = 0; ch < 2; ch++) {
    for (let i = 0; i < a[ch].length; i++) {
      if (!isFinite(b[ch][i]) || !isFinite(a[ch][i])) nan = true;
      const d = a[ch][i] - b[ch][i];
      maxAbs = Math.max(maxAbs, Math.abs(d));
      se += d * d; sr += a[ch][i] ** 2;
    }
  }
  return { maxAbs, relDb: 10 * Math.log10(Math.max(se, 1e-30) / Math.max(sr, 1e-30)), nan };
}

const COEFFS_B = [[0.62,0],[0,0.62],[0.44,0.44],[0,0],[0.44,-0.44],[-0.44,0.44],[0.31,-0.31],[-0.31,0.31]];
const TRUE71 = new Float32Array(64);
for (const s of [0, 1, 4, 5, 6, 7]) TRUE71[s * 8 + s] = 1;
TRUE71[2 * 8 + 2] = 1; TRUE71[2 * 8 + 3] = 1;
const COEFFS_B_LFE = COEFFS_B.map((c) => [...c]); COEFFS_B_LFE[3] = [0.5, 0.5];

const PAIRS = [
  ["128simd", "tests/upmix71-baseline/upmix71.wasm", "vendor/upmix71/upmix71-128simd.wasm"],
  ["512", "tests/upmix71-baseline/upmix71-512.wasm", "vendor/upmix71/upmix71-512.wasm"],
];
const SCENARIOS = [
  ["Method B enhanced", () => ({ taps: 1024, params: makeParams(stereoMatrix(COEFFS_B), 1024), blocks: noiseBlocks(20, 128, 987654321, "stereo") })],
  ["Method B exact", () => ({ taps: 1024, params: makeParams(stereoMatrix(COEFFS_B), 1024, { exact: 1 }), blocks: noiseBlocks(20, 128, 987654321, "stereo") })],
  ["True7.1 C+SUB exact", () => ({ taps: 1024, params: makeParams(TRUE71, 1024, { exact: 1, delays: [0,0,0,0,0,0,0,0] }), blocks: noiseBlocks(16, 128, 13579, "mc") })],
  ["frac-delay exact", () => ({ taps: 1024, params: makeParams(stereoMatrix(COEFFS_B), 1024, { exact: 1, delays: [0,0,0,0,3,3,10,10], fracs: [0,0,0,0,0.5,0.5,0.25,0.75] }), blocks: noiseBlocks(20, 128, 987654321, "stereo") })],
  ["LFE LP exact-flag", () => ({ taps: 1024, params: makeParams(stereoMatrix(COEFFS_B_LFE), 1024, { exact: 1, lp: true }), blocks: noiseBlocks(20, 128, 987654321, "stereo") })],
  ["odd taps=1000 exact", () => ({ taps: 1000, params: makeParams(stereoMatrix(COEFFS_B), 1000, { exact: 1 }), blocks: noiseBlocks(20, 128, 987654321, "stereo") })],
  ["taps=37 exact", () => ({ taps: 37, params: makeParams(stereoMatrix(COEFFS_B), 37, { exact: 1 }), blocks: noiseBlocks(20, 128, 987654321, "stereo") })],
  ["taps=8192 decay", () => ({ taps: 8192, decay: 1200, params: makeParams(stereoMatrix(COEFFS_B), 8192, { exact: 1 }), blocks: noiseBlocks(12, 128, 987654321, "stereo") })],
];

let fail = 0;
for (const [label, make] of SCENARIOS) {
  const { taps, decay, params, blocks } = make();
  const irs = genIrs(taps, decay ?? 300);
  for (const [pairLabel, oldPath, newPath] of PAIRS) {
    const oldInst = await makeInstance(oldPath);
    uploadIrAndParams(oldInst, irs, taps, params);
    const a = runStream(oldInst, blocks);
    const newInst = await makeInstance(newPath);
    uploadIrAndParams(newInst, irs, taps, params);
    const b = runStream(newInst, blocks);
    const { maxAbs, relDb, nan } = compare(a, b);
    const ok = !nan && maxAbs < 5e-4 && relDb <= -100;
    console.log(`${pairLabel} ${label}: maxAbs=${maxAbs.toExponential(2)} residual=${relDb.toFixed(1)} dB ${nan ? "NaN! " : ""}${ok ? "PASS" : "FAIL"}`);
    if (!ok) fail++;
  }
}
process.exit(fail ? 1 : 0);
