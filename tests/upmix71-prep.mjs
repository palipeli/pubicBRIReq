#!/usr/bin/env node
// Upmix71 prep-export oracle test: vendor/upmix71 non-realtime exports
// (collapsed_render, blend_neighbor_pair, calib_trims,
// prep_direct_attenuation, prep_tail_decorrelate, prep_symmetrize) against
// independent JS references transcribed from js/upmix71.js semantics.
// Gate: rel RMS <= -100 dB per buffer (calib vectors: max abs <= 1e-6).
// Run: node tests/upmix71-prep.mjs
import { readFileSync } from "node:fs";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";

const ROOT = join(dirname(fileURLToPath(import.meta.url)), "..");
const FS = 48000;
let seed = 4242;
const rnd = () => { seed = (seed * 1103515245 + 12345) & 0x7fffffff; return seed / 0x40000000 - 1; };

function makeFloats(taps) {
  const f = new Float32Array(16 * taps);
  for (let p = 0; p < 16; p++) {
    const peakPos = 40 + ((p * 37) % 300);
    for (let k = 0; k < taps; k++) {
      let v = rnd() * Math.exp(-k / (taps / 5)) * 0.35;
      const d = k - peakPos;
      v += 0.8 * Math.exp(-Math.abs(d) / 6) * Math.cos(d * 0.7);
      f[p * taps + k] = v;
    }
  }
  return f;
}

// ---------- JS references (from js/upmix71.js semantics) ----------
function measureDirectWindowAbs(absArr, searchN) {
  const len = absArr.length;
  const n = Math.max(1, Math.min(searchN, len));
  let peak = 0, pk = -1;
  for (let i = 0; i < n; i++) { const a = absArr[i]; if (a > pk) { pk = a; peak = i; } }
  if (!(pk > 0)) return { peak, lo: 0, hi: Math.min(len - 1, 16) };
  const thr = pk * 0.1;
  let lo = peak; while (lo > 0 && absArr[lo - 1] > thr) lo--;
  let hi = peak; while (hi < len - 1 && absArr[hi + 1] > thr) hi++;
  const capHalf = Math.max(16, Math.round(n * 0.15));
  const halfL = Math.min(capHalf, Math.max(16, Math.ceil((peak - lo) * 6)));
  const halfR = Math.min(capHalf, Math.max(16, Math.ceil((hi - peak) * 6)));
  return { peak, lo: Math.max(0, peak - halfL), hi: Math.min(len - 1, peak + halfR) };
}
function applyWinGain(seg, win, gainLin) {
  const span = Math.max(1, win.hi - win.lo);
  const cut = 1.0 - gainLin;
  for (let i = win.lo; i <= win.hi; i++) {
    const u = (i - win.lo) / span;
    seg[i] *= (1.0 - (0.5 - 0.5 * Math.cos(2 * Math.PI * u)) * cut);
  }
}
function jsDirectAttenuation(floatsIn, taps, searchN, gainLin, centerOnly) {
  const floats = Float32Array.from(floatsIn);
  const segs = Array.from({ length: 16 }, (_, i) => floats.subarray(i * taps, (i + 1) * taps));
  if (!centerOnly) {
    for (let s = 0; s < 2; s++) for (let ear = 0; ear < 2; ear++) {
      const seg = segs[s * 2 + ear];
      applyWinGain(seg, measureDirectWindowAbs(Float64Array.from(seg, (v) => Math.abs(v)), searchN), gainLin);
    }
  }
  const L = segs[4], R = segs[5];
  const comb = new Float64Array(taps);
  for (let i = 0; i < taps; i++) comb[i] = Math.abs(L[i]) + Math.abs(R[i]);
  const win = measureDirectWindowAbs(comb, searchN);
  applyWinGain(L, win, gainLin); applyWinGain(R, win, gainLin);
  return floats;
}
function jsTailBoundary(seg, fs) {
  const len = seg.length;
  const searchN = Math.max(32, Math.min(len, Math.round(0.010 * fs)));
  let peak = 0, pk = -1;
  for (let i = 0; i < searchN; i++) { const a = Math.abs(seg[i]); if (a > pk) { pk = a; peak = i; } }
  const block = Math.max(8, Math.round(0.005 * fs));
  const nBlocks = Math.max(1, Math.floor((len - peak) / block));
  const env = new Float64Array(nBlocks);
  for (let b = 0; b < nBlocks; b++) {
    let e = 0; const s0 = peak + b * block;
    for (let i = s0; i < Math.min(len, s0 + block); i++) e += seg[i] * seg[i];
    env[b] = Math.sqrt(e / block);
  }
  let ref = 0;
  for (let b = 0; b < Math.min(3, nBlocks); b++) ref = Math.max(ref, env[b]);
  const loBound = peak + Math.round(0.005 * fs);
  const hiBound = Math.min(len, peak + Math.round(0.120 * fs));
  if (!(ref > 0)) return Math.min(hiBound, loBound);
  for (let b = 1; b + 3 < nBlocks; b++) {
    if (env[b] < ref * 0.1 && env[b + 1] < ref * 0.178 && env[b + 2] < ref * 0.178 && env[b + 3] < ref * 0.178) {
      return Math.max(loBound, Math.min(hiBound, peak + b * block));
    }
  }
  return hi_bound_helper(hiBound);
}
function hi_bound_helper(h) { return h; }
function jsTailDecorrelate(floatsIn, taps, fs) {
  const floats = Float32Array.from(floatsIn);
  const segs = Array.from({ length: 16 }, (_, i) => floats.subarray(i * taps, (i + 1) * taps));
  const fade = Math.max(16, Math.round(0.005 * fs));
  segs.forEach((seg, p) => {
    const len = seg.length;
    const boundary = jsTailBoundary(seg, fs);
    if (boundary + fade + 64 >= len) return;
    let lcg = (0x9E3779B9 ^ Math.imul(p + 1, 2654435761) ^ len) >>> 0;
    const rnd2 = () => { lcg = (Math.imul(lcg, 1664525) + 1013904223) >>> 0; return lcg / 4294967296; };
    const sections = [
      { g: 0.65, d: Math.max(8, Math.round((0.003 + 0.017 * rnd2()) * fs)) },
      { g: 0.45, d: Math.max(8, Math.round((0.003 + 0.017 * rnd2()) * fs)) },
    ];
    const maxD = Math.max(sections[0].d, sections[1].d);
    const start = Math.max(0, boundary - maxD);
    let cur = Float64Array.from(seg.subarray(start));
    const clen = cur.length;
    for (const { g, d } of sections) {
      const inp = cur; const out = new Float64Array(clen);
      for (let n = 0; n < clen; n++) {
        const xd = n - d >= 0 ? inp[n - d] : 0;
        const yd = n - d >= 0 ? out[n - d] : 0;
        out[n] = xd + g * yd - g * inp[n];
      }
      cur = out;
    }
    let eOrig = 0, eProc = 0;
    for (let i = boundary; i < len; i++) { eOrig += seg[i] * seg[i]; eProc += cur[i - start] * cur[i - start]; }
    const scale = eProc > 0 && eOrig > 0 ? Math.sqrt(eOrig / eProc) : 1.0;
    for (let i = boundary; i < Math.min(len, boundary + fade); i++) {
      const u = (i - boundary) / fade;
      const w = 0.5 - 0.5 * Math.cos(Math.PI * u);
      seg[i] = seg[i] * (1 - w) + cur[i - start] * scale * w;
    }
    for (let i = boundary + fade; i < len; i++) seg[i] = cur[i - start] * scale;
  });
  return floats;
}
function jsSymmetrize(floatsIn, taps) {
  const floats = Float32Array.from(floatsIn);
  const lBase = 4 * taps, rBase = 5 * taps;
  for (let i = 0; i < taps; i++) {
    const avg = 0.5 * (floats[lBase + i] + floats[rBase + i]);
    floats[lBase + i] = avg; floats[rBase + i] = avg;
  }
  return floats;
}
function jsCollapsed(floats, taps, matrix, gains, delays, lp, lfeTail, newTaps) {
  const out = new Float32Array(16 * newTaps);
  for (let b = 0; b < 2; b++) for (let ear = 0; ear < 2; ear++) {
    const acc = out.subarray((b * 2 + ear) * newTaps, (b * 2 + ear + 1) * newTaps);
    for (let s = 0; s < 8; s++) {
      const w = matrix[s * 8 + b] * gains[s];
      if (!w) continue;
      const dTot = Math.max(0, delays[s]);
      const dInt = Math.floor(dTot), frac = dTot - dInt;
      const src = floats.subarray((s * 2 + ear) * taps, (s * 2 + ear + 1) * taps);
      let filt = null;
      const srcLen = s === 3 ? taps + lfeTail : taps;
      if (s === 3) {
        filt = new Float64Array(srcLen);
        let x1 = 0, x2 = 0, y1 = 0, y2 = 0;
        for (let i = 0; i < srcLen; i++) {
          const xv = i < taps ? src[i] : 0;
          const y = lp[0] * xv + lp[1] * x1 + lp[2] * x2 - lp[3] * y1 - lp[4] * y2;
          x2 = x1; x1 = xv; y2 = y1; y1 = y; filt[i] = y;
        }
      }
      for (let i = 0; i < srcLen; i++) {
        const v = (filt ? filt[i] : src[i]) * w;
        acc[i + dInt] += v * (1 - frac);
        if (frac > 0) acc[i + dInt + 1] += v * frac;
      }
    }
  }
  return out.subarray(0, 4 * newTaps); // app allocates 16*newTaps; 4 paths used
}
function jsBlendEar(main, neigh, w, searchN) {
  const len = main.length;
  const pkM = measureDirectWindowAbs(Float64Array.from(main, (v) => Math.abs(v)), searchN).peak;
  const pkN = measureDirectWindowAbs(Float64Array.from(neigh, (v) => Math.abs(v)), searchN).peak;
  const shift = pkM - pkN;
  const out = new Float32Array(len);
  let eMain = 0, eOut = 0;
  for (let i = 0; i < len; i++) {
    const j = i - shift;
    const nv = (j >= 0 && j < len) ? neigh[j] : 0;
    const v = (1 - w) * main[i] + w * nv;
    out[i] = v; eMain += main[i] * main[i]; eOut += v * v;
  }
  if (eOut > 0 && eMain > 0) { const s = Math.sqrt(eMain / eOut); for (let i = 0; i < len; i++) out[i] *= s; }
  return out;
}
function jsCalib(floats, taps, searchN) {
  const peakFracOf = (seg) => {
    const p = measureDirectWindowAbs(Float64Array.from(seg, (v) => Math.abs(v)), searchN).peak;
    const a0 = p > 0 ? Math.abs(seg[p - 1]) : 0;
    const a1 = Math.abs(seg[p]);
    const a2 = p + 1 < seg.length ? Math.abs(seg[p + 1]) : 0;
    const den = a0 - 2 * a1 + a2;
    let off = den < 0 ? 0.5 * (a0 - a2) / den : 0;
    if (!isFinite(off)) off = 0;
    return p + Math.max(-1, Math.min(1, off));
  };
  const peaks = new Float64Array(8);
  for (let s = 0; s < 8; s++) {
    const segL = floats.subarray((s * 2) * taps, (s * 2 + 1) * taps);
    const segR = floats.subarray((s * 2 + 1) * taps, (s * 2 + 2) * taps);
    peaks[s] = s === 2 ? 0.5 * (peakFracOf(segL) + peakFracOf(segR))
      : (s === 1 || s === 5 || s === 7) ? peakFracOf(segR) : peakFracOf(segL);
  }
  const act = [0, 1, 2, 4, 5, 6, 7].map((s) => peaks[s]).sort((a, b) => a - b);
  const median = act[act.length >> 1];
  const trims = new Float64Array(8);
  let mn = Infinity;
  for (const s of [0, 1, 2, 4, 5, 6, 7]) { trims[s] = median - peaks[s]; mn = Math.min(mn, trims[s]); }
  if (mn < 0) for (let s = 0; s < 8; s++) trims[s] -= mn;
  trims[3] = 0;
  return { peaks, trims, median };
}

// ---------- comparison ----------
let failures = 0;
function relDb(ref, got) {
  let ss = 0, bs = 0;
  for (let i = 0; i < ref.length; i++) { const d = ref[i] - got[i]; ss += d * d; bs += ref[i] * ref[i]; }
  const rms = Math.sqrt(ss / ref.length), brms = Math.sqrt(bs / ref.length);
  return rms === 0 ? -Infinity : 20 * Math.log10(rms / (brms || 1));
}
function check(name, ref, got) {
  const db = relDb(ref, got);
  const ok = db <= -100;
  if (!ok) failures++;
  console.log(`${name.padEnd(38)} rel=${db.toFixed(1).padStart(8)} dB  ${ok ? "PASS" : "FAIL"}`);
}

// ---------- per-variant run ----------
const TAPS = 2048, SEARCH_N = Math.max(32, Math.min(TAPS, Math.round(0.010 * FS)));
const floats = makeFloats(TAPS);
const matrix = new Float64Array(64);
for (let s = 0; s < 8; s++) for (let b = 0; b < 2; b++) matrix[s * 8 + b] = ((s * 7 + b * 3) % 5) * 0.25 - 0.3;
const gains = new Float64Array([1, 0.9, 1.1, 0.8, 0, 0.7, 0.6, 0.5]);
const delays = new Float64Array([0, 1.5, 17.25, 3.75, 0, 22.5, 9.125, 4]);
const lp = new Float64Array([0.01, 0.02, 0.01, -1.6, 0.65]); // arbitrary stable LP coeffs
const maxD = Math.max(0, ...delays);
const lfeTail = Math.round(0.050 * FS); // LFE gain nonzero in `gains`
const newTaps = TAPS + Math.ceil(maxD) + 1 + lfeTail;
const refCollapsed = jsCollapsed(floats, TAPS, matrix, gains, delays, lp, lfeTail, newTaps);
const refBlend = [0, 1].map((ear) => jsBlendEar(floats.subarray(ear * TAPS, (ear + 1) * TAPS), floats.subarray((8 + ear) * TAPS, (9 + ear) * TAPS), 0.35, SEARCH_N));
const refCalib = jsCalib(floats, TAPS, SEARCH_N);
const gainLin = Math.pow(10, -6 / 20);
const refDirectFront = jsDirectAttenuation(floats, TAPS, SEARCH_N, gainLin, false);
const refDirectCenter = jsDirectAttenuation(floats, TAPS, SEARCH_N, gainLin, true);
const refTail = jsTailDecorrelate(floats, TAPS, FS);
const refSym = jsSymmetrize(floats, TAPS);

for (const variant of ["upmix71.wasm", "upmix71-128simd.wasm", "upmix71-512.wasm"]) {
  const bytes = readFileSync(join(ROOT, "vendor/upmix71", variant));
  const { instance } = await WebAssembly.instantiate(bytes, {});
  const ex = instance.exports;
  const alloc = (arr) => {
    const ptr = ex.alloc_bytes(arr.byteLength);
    new (arr instanceof Float64Array ? Float64Array : Float32Array)(ex.memory.buffer, ptr, arr.length).set(arr);
    return ptr;
  };
  const f32At = (ptr, n) => Float32Array.from(new Float32Array(ex.memory.buffer, ptr, n));
  const tag = variant.replace("upmix71", "").replace(".wasm", "");
  {
    const inPtr = alloc(floats);
    const matPtr = alloc(matrix), gPtr = alloc(gains), dPtr = alloc(delays), lpPtr = alloc(lp);
    const outPtr = ex.alloc_bytes(4 * newTaps * 4 * 4);
    const nt = ex.collapsed_render(inPtr, TAPS, matPtr, gPtr, dPtr, lpPtr, lfeTail, outPtr, newTaps);
    if (nt !== newTaps) { failures++; console.log(`${tag} collapsed_render returned ${nt} want ${newTaps} FAIL`); }
    else check(`${tag} collapsed_render`, refCollapsed, f32At(outPtr, 4 * newTaps));
    ex.free_bytes(inPtr, floats.byteLength); ex.free_bytes(matPtr, 64 * 8); ex.free_bytes(gPtr, 8 * 8);
    ex.free_bytes(dPtr, 8 * 8); ex.free_bytes(lpPtr, 5 * 8); ex.free_bytes(outPtr, 4 * newTaps * 16);
  }
  for (let ear = 0; ear < 2; ear++) {
    const main = floats.subarray(ear * TAPS, (ear + 1) * TAPS);
    const neigh = floats.subarray((8 + ear) * TAPS, (9 + ear) * TAPS);
    const mPtr = alloc(main), nPtr = alloc(neigh), oPtr = ex.alloc_bytes(TAPS * 4);
    const ok = ex.blend_neighbor_pair(mPtr, nPtr, TAPS, SEARCH_N, 0.35, oPtr);
    if (!ok) { failures++; console.log(`${tag} blend ear${ear} returned 0 FAIL`); }
    else check(`${tag} blend_neighbor_pair ear${ear}`, refBlend[ear], f32At(oPtr, TAPS));
    ex.free_bytes(mPtr, TAPS * 4); ex.free_bytes(nPtr, TAPS * 4); ex.free_bytes(oPtr, TAPS * 4);
  }
  {
    const inPtr = alloc(floats);
    const pPtr = ex.alloc_bytes(8 * 8), tPtr = ex.alloc_bytes(8 * 8);
    const median = ex.calib_trims(inPtr, TAPS, SEARCH_N, pPtr, tPtr);
    const peaks = Float64Array.from(new Float64Array(ex.memory.buffer, pPtr, 8));
    const trims = Float64Array.from(new Float64Array(ex.memory.buffer, tPtr, 8));
    let mx = Math.abs(median - refCalib.median);
    for (let i = 0; i < 8; i++) mx = Math.max(mx, Math.abs(peaks[i] - refCalib.peaks[i]), Math.abs(trims[i] - refCalib.trims[i]));
    const ok = mx <= 1e-6;
    if (!ok) failures++;
    console.log(`${`${tag} calib_trims`.padEnd(38)} maxAbs=${mx.toExponential(2).padStart(10)}  ${ok ? "PASS" : "FAIL"}`);
    ex.free_bytes(inPtr, floats.byteLength); ex.free_bytes(pPtr, 64); ex.free_bytes(tPtr, 64);
  }
  const prepCase = (name, ref, fn) => {
    const inPtr = alloc(floats);
    fn(inPtr);
    check(`${tag} ${name}`, ref, f32At(inPtr, 16 * TAPS));
    ex.free_bytes(inPtr, floats.byteLength);
  };
  prepCase("prep_direct_attenuation front", refDirectFront, (p) => ex.prep_direct_attenuation(p, TAPS, SEARCH_N, gainLin, 0));
  prepCase("prep_direct_attenuation center", refDirectCenter, (p) => ex.prep_direct_attenuation(p, TAPS, SEARCH_N, gainLin, 1));
  prepCase("prep_tail_decorrelate", refTail, (p) => ex.prep_tail_decorrelate(p, TAPS, FS));
  prepCase("prep_symmetrize", refSym, (p) => ex.prep_symmetrize(p, TAPS));
}

console.log(failures ? `\n${failures} FAILURES` : "\nALL PASS");
process.exit(failures ? 1 : 0);
