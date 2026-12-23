#!/usr/bin/env node
// Peak estimator oracle test: vendor/upmix71 `peak_db_from_ir` against an
// independent JS reference of the documented math (weighted binaural IR sum ->
// real FFT -> band-edge-levelled peak -> dB -> half-even 1 dp).
// Run: node tests/upmix71-peak.mjs
import { readFileSync } from "node:fs";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";

const ROOT = join(dirname(fileURLToPath(import.meta.url)), "..");
const bytes = readFileSync(join(ROOT, "vendor/upmix71/upmix71-512.wasm"));
const { instance } = await WebAssembly.instantiate(bytes, {});
const ex = instance.exports;

const TAPS = 1024, SR = 48000;
let seed = 7;
const rnd = () => { seed = (seed * 1103515245 + 12345) & 0x7fffffff; return seed / 0x40000000 - 1; };
const ir = new Float32Array(16 * TAPS);
for (let p = 0; p < 16; p++) {
  for (let k = 0; k < TAPS; k++) ir[p * TAPS + k] = rnd() * Math.exp(-k / 200) * 0.4;
}
const weights = new Float32Array(16);
for (let i = 0; i < 16; i++) weights[i] = (i % 4 === 3) ? 0 : 0.3 + 0.1 * (i % 5);

// --- independent JS reference ---
function nextPow2(n) { let p = 1; while (p < n) p <<= 1; return p; }
function fft2(re, im) {
  const n = re.length;
  for (let i = 1, j = 0; i < n; i++) {
    let bit = n >> 1;
    for (; j & bit; bit >>= 1) j ^= bit;
    j ^= bit;
    if (i < j) { [re[i], re[j]] = [re[j], re[i]]; [im[i], im[j]] = [im[j], im[i]]; }
  }
  for (let len = 2; len <= n; len <<= 1) {
    const ang = -2 * Math.PI / len, wr = Math.cos(ang), wi = Math.sin(ang);
    for (let i = 0; i < n; i += len) {
      let cr = 1, ci = 0;
      for (let k = 0; k < len / 2; k++) {
        const ur = re[i + k], ui = im[i + k];
        const vr = re[i + k + len / 2] * cr - im[i + k + len / 2] * ci;
        const vi = re[i + k + len / 2] * ci + im[i + k + len / 2] * cr;
        re[i + k] = ur + vr; im[i + k] = ui + vi;
        re[i + k + len / 2] = ur - vr; im[i + k + len / 2] = ui - vi;
        const nr = cr * wr - ci * wi; ci = cr * wi + ci * wr; cr = nr;
      }
    }
  }
}
function halfEven(x) { const f = Math.floor(x); return (x - f === 0.5) ? (f % 2 === 0 ? f : f + 1) : Math.round(x); }
function jsPeak(lo, hi) {
  const nFft = Math.max(65536, nextPow2(2 * TAPS)), half = nFft / 2 + 1;
  let peakDb = -120;
  for (let ear = 0; ear < 2; ear++) {
    const re = new Float64Array(nFft), im = new Float64Array(nFft);
    for (let s = 0; s < 8; s++) {
      const w = weights[s * 2 + ear];
      if (!w) continue;
      for (let i = 0; i < TAPS; i++) re[i] += ir[(s * 2 + ear) * TAPS + i] * w;
    }
    fft2(re, im);
    const binHz = SR / nFft, loBin = Math.max(0, Math.floor(lo / binHz)), hiBin = Math.min(half - 1, Math.floor(hi / binHz));
    let mx = 0;
    for (let b = 0; b < half; b++) {
      const bb = b < loBin ? loBin : b >= hiBin ? Math.max(loBin, hiBin - 1) : b;
      const mag = Math.hypot(re[bb], im[bb]);
      if (mag > mx) mx = mag;
    }
    if (mx > 0) peakDb = Math.max(peakDb, 20 * Math.log10(mx));
  }
  return halfEven(peakDb * 10) / 10;
}

// --- Rust export ---
const ptr = ex.peak_ir_reserve(16 * TAPS);
new Float32Array(ex.memory.buffer).set(ir, ptr / 4);
new Float32Array(ex.memory.buffer).set(weights, ex.staging_ptr() / 4);

// Forced runs: each band through one implementation only, then compared.
const BANDS = [[10, 19000, "all"], [10, 120, "low"], [800, 1200, "mid"]];
const jsRun = BANDS.map(([lo, hi, name]) => ({ name, db: jsPeak(lo, hi) }));
const wasmRun = BANDS.map(([lo, hi, name]) => ({ name, db: ex.peak_db_from_ir(TAPS, SR, lo, hi) }));

let worst = 0, failed = 0;
for (let i = 0; i < BANDS.length; i++) {
  const name = BANDS[i][2];
  const js = jsRun[i].db, wasm = wasmRun[i].db;
  const diff = Math.abs(js - wasm);
  worst = Math.max(worst, diff);
  const ok = diff <= 0.05;
  if (!ok) failed++;
  console.log(`${name.padEnd(4)} forced-JS=${js.toFixed(3)} dB  forced-WASM=${wasm.toFixed(3)} dB  diff=${diff.toExponential(2)} dB  ${ok ? "PASS" : "FAIL"}`);
}
console.log(`worst diff ${worst.toExponential(2)} dB -> ${failed ? "FAIL" : "ALL PASS"}`);
process.exit(failed ? 1 : 0);
