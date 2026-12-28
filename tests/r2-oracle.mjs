// R2 oracle gate: Rust ports in ash-core/app-core must reproduce the JS
// originals. Part 1 (B5): ash-core `analyze_chain` vs the real JS
// `recalculateAll` (vm-loaded calculation-engine.js with glue backed by
// the same ash-core wasm kernels the browser uses).
// Further parts (app-core parsers/mushra/exporters/undo/main-corrections)
// are appended below as those ports land.
//
// Usage: node tests/r2-oracle.mjs
import fs from "node:fs";
import path from "node:path";
import vm from "node:vm";
import { fileURLToPath } from "node:url";

const ROOT = path.dirname(path.dirname(fileURLToPath(import.meta.url)));
const failures = [];
const check = (name, ok, extra = "") => {
  console.log(`${ok ? "PASS" : "FAIL"} ${name}${extra ? " :: " + extra : ""}`);
  if (!ok) failures.push(name);
};
const maxAbsDiff = (a, b) => {
  if (!a || !b || a.length !== b.length) return Infinity;
  let m = 0;
  for (let i = 0; i < a.length; i++) m = Math.max(m, Math.abs(a[i] - b[i]));
  return m;
};

// --- ash-core instance + thin FFI glue (signatures per js/ash-worker-pool.js)
const ashBytes = fs.readFileSync(path.join(ROOT, "vendor", "ash-core", "ash-core-simd.wasm"));
const { instance: ashInst } = await WebAssembly.instantiate(ashBytes, {});
const ex = ashInst.exports;
ex.init();
const mem64 = () => new Float64Array(ex.memory.buffer);
function allocF64(arr) {
  const ptr = ex.alloc_bytes(Math.max(8, arr.length * 8));
  mem64().set(arr, ptr >> 3);
  return ptr;
}
function freeArr(ptr, len) { try { ex.free_bytes(ptr, Math.max(8, len * 8)); } catch {} }
function callF64(fn, arrs, n, scalarArgs = []) {
  const ptrs = arrs.map(allocF64);
  const outs = ptrs.map((p) => p); // caller reads via returned ptrs
  return { ptrs, run: () => { fn(...scalarArgs, ...ptrs); }, outs };
}

function evalPchipBatchWasm(points, queries) {
  if (!points?.length || !queries?.length) return null;
  const n = points.length;
  const pf = ex.alloc_bytes(n * 8), pd = ex.alloc_bytes(n * 8);
  const qP = ex.alloc_bytes(queries.length * 8), oP = ex.alloc_bytes(queries.length * 8);
  try {
    mem64().set(points.map((p) => p.f), pf >> 3);
    mem64().set(points.map((p) => p.db), pd >> 3);
    mem64().set(queries, qP >> 3);
    if (!ex.pchip_eval_batch(pf, pd, n, qP, queries.length, oP)) return null;
    return Float64Array.from(new Float64Array(ex.memory.buffer, oP, queries.length));
  } catch { return null; } finally {
    ex.free_bytes(pf, n * 8); ex.free_bytes(pd, n * 8);
    ex.free_bytes(qP, queries.length * 8); ex.free_bytes(oP, queries.length * 8);
  }
}
function applyOctaveSmoothingWasm(dbArr, octaves, domain = "power") {
  if (!octaves || octaves <= 1e-5) return null;
  const stepOct = Math.log2(freqGridRef[1] / freqGridRef[0]);
  const sigma = (octaves / (2 * Math.sqrt(2 * Math.LN2))) / stepOct;
  if (!(sigma >= 0.25)) return null;
  const n = dbArr.length;
  const iP = allocF64(dbArr), oP = ex.alloc_bytes(n * 8);
  try {
    ex.octave_smoothing(iP, n, stepOct, octaves, domain === "power" ? 1 : 0, oP);
    return Float64Array.from(new Float64Array(ex.memory.buffer, oP, n));
  } finally { freeArr(iP, n); ex.free_bytes(oP, n * 8); }
}
function designBiquadWasm(typeCode, f0, gainDb, q, fs) {
  const oP = ex.alloc_bytes(40);
  try {
    if (!ex.design_biquad(typeCode, Number(f0) || 0, Number(gainDb) || 0, Number(q) || 0, fs, oP)) return null;
    const o = new Float64Array(ex.memory.buffer, oP, 5);
    return { b0: o[0], b1: o[1], b2: o[2], a1: o[3], a2: o[4] };
  } finally { ex.free_bytes(oP, 40); }
}
function firstOrderShelfWasm(fc, gainDb, fs) {
  const oP = ex.alloc_bytes(24);
  try {
    if (!ex.first_order_shelf(Number(fc) || 0, Number(gainDb) || 0, fs, oP)) return null;
    const o = new Float64Array(ex.memory.buffer, oP, 3);
    return { b0: o[0], b1: o[1], a1: o[2] };
  } finally { ex.free_bytes(oP, 24); }
}
function evalFirstOrderDbWasm(b0, b1, a1, f, fs) { return ex.eval_first_order_db(b0, b1, a1, f, fs); }
function evalBiquadGridDbWasm(c, cosW, sinW, cos2W, sin2W, out, accumulate) {
  const n = out.length;
  const cP = allocF64([c.b0, c.b1, c.b2, c.a1, c.a2]);
  const a = allocF64(cosW), b = allocF64(sinW), cc = allocF64(cos2W), d = allocF64(sin2W);
  const oP = ex.alloc_bytes(n * 8);
  try {
    if (accumulate) mem64().set(out, oP >> 3);
    ex.eval_biquad_grid_db(cP, a, b, cc, d, n, oP, accumulate ? 1 : 0);
    out.set(new Float64Array(ex.memory.buffer, oP, n));
    return true;
  } finally { freeArr(cP, 5); freeArr(a, n); freeArr(b, n); freeArr(cc, n); freeArr(d, n); ex.free_bytes(oP, n * 8); }
}
function evalTiltGridDbWasm(coeffFlat, trimDb, freqs, fs, out) {
  const n = out.length;
  const cP = allocF64(coeffFlat), fP = allocF64(freqs), oP = ex.alloc_bytes(n * 8);
  try {
    ex.eval_tilt_grid_db(cP, coeffFlat.length / 3, fP, fs, trimDb, n, oP);
    out.set(new Float64Array(ex.memory.buffer, oP, n));
    return true;
  } finally { freeArr(cP, coeffFlat.length); freeArr(fP, n); ex.free_bytes(oP, n * 8); }
}
function evalCrossfeedGridDbWasm(xGainSq, b0, a1, freqs, fs, out) {
  const n = out.length;
  const fP = allocF64(freqs), oP = ex.alloc_bytes(n * 8);
  try {
    ex.eval_crossfeed_grid_db(xGainSq, b0, a1, fP, fs, n, oP);
    out.set(new Float64Array(ex.memory.buffer, oP, n));
    return true;
  } finally { freeArr(fP, n); ex.free_bytes(oP, n * 8); }
}
const RBJ_TYPE_CODE_MAP = {
  pk: 0, peaking: 0, ls: 1, lowshelf: 1, lsc: 1, hs: 2, highshelf: 2, hsc: 2,
  lp: 3, lowpass: 3, hp: 4, highpass: 4, bp: 5, bandpass: 5, no: 6, notch: 6, ap: 7, allpass: 7,
};
function computeBiquadCoeffs(type, f0, gainDb, q, fs) {
  const t = (type || "pk").toLowerCase();
  if (RBJ_TYPE_CODE_MAP[t] !== undefined) {
    const wc = designBiquadWasm(RBJ_TYPE_CODE_MAP[t], f0, gainDb, q, fs);
    if (wc) return wc;
  }
  throw new Error("ash-core unavailable (biquad design)");
}
function computeFirstOrderShelfCoeffs(fc, gainDb, fs) { return firstOrderShelfWasm(fc, gainDb, fs); }
function evalFirstOrderIirMagDb(c, f, fs) { return evalFirstOrderDbWasm(c.b0, c.b1, c.a1, f, fs); }
function createLogPchipInterpolator(rawPoints) {
  if (!rawPoints || !rawPoints.length) return () => 0.0;
  return (freq) => evalPchipBatchWasm(rawPoints, [freq])[0];
}
function evalTiltEqGridDb(f0, sl, fs) {
  const out = new Float64Array(GRID_SIZE_REF);
  if (Math.abs(sl) <= 1e-6) return out;
  const pivot = Math.max(1.0, Number(f0) || 1000.0);
  const shelfFreqs = [28, 79, 224, 632, 1789, 5060, 14310];
  const shelfGainDb = Math.max(-24, Math.min(24, 1.5 * sl));
  const shelves = shelfFreqs.map((fc) => computeFirstOrderShelfCoeffs(fc, shelfGainDb, fs));
  let cascade1kDb = 0.0;
  for (const s of shelves) cascade1kDb += evalFirstOrderIirMagDb(s, 1000.0, fs);
  const trimDb = Math.max(-36, Math.min(36, sl * Math.log2(1000.0 / pivot) - cascade1kDb));
  const coeffFlat = new Float64Array(shelves.length * 3);
  shelves.forEach((s, i) => { coeffFlat[i * 3] = s.b0; coeffFlat[i * 3 + 1] = s.b1; coeffFlat[i * 3 + 2] = s.a1; });
  if (evalTiltGridDbWasm(coeffFlat, trimDb, freqGridRef, fs, out)) return out;
  throw new Error("ash-core unavailable (tilt grid evaluation)");
}
function evalCrossfeedGridDb(lv, dl, lf, fs) {
  const out = new Float64Array(GRID_SIZE_REF);
  const xGain = Math.pow(10.0, (lv ?? -7.8) / 20.0);
  const fc = Math.max(20, Math.min(fs * 0.48, lf ?? 634));
  const K = Math.tan((Math.PI * fc) / fs);
  const b0 = K / (1.0 + K);
  const a1 = (K - 1.0) / (1.0 + K);
  if (evalCrossfeedGridDbWasm(xGain * xGain, b0, a1, freqGridRef, fs, out)) return out;
  throw new Error("ash-core unavailable (crossfeed grid evaluation)");
}
let GRID_SIZE_REF = 1024;
let freqGridRef = null;

// --- JS fixture context ---------------------------------------------------------
function makeJsContext() {
  const el = () => ({
    classList: { toggle() {}, add() {}, remove() {} }, style: {}, textContent: "", className: "",
    value: "", addEventListener() {}, appendChild() {}, remove() {}, click() {}, dataset: {},
    querySelector: () => null, querySelectorAll: () => [],
  });
  const ctx = {
    console, setTimeout, clearTimeout, setInterval: () => 0, clearInterval() {},
    document: {
      getElementById: () => el(), createElement: () => el(), addEventListener() {},
      querySelectorAll: () => [], body: el(), documentElement: { getAttribute: () => "dark" },
    },
    localStorage: { getItem: () => null, setItem() {}, removeItem() {} },
    performance: { now: () => Date.now() },
    showToast() {}, renderCanvas() {}, scheduleAudioDspUpdate() {},
    syncSlotCardVisuals() {}, renderPeqWorkbench() {}, renderUtilityPipelineList() {},
    evalPchipBatchWasm, applyOctaveSmoothingWasm, evalBiquadGridDbWasm,
    evalTiltGridDbWasm, evalCrossfeedGridDbWasm, computeBiquadCoeffs,
    computeFirstOrderShelfCoeffs, evalFirstOrderIirMagDb, createLogPchipInterpolator,
    evalTiltEqGridDb, evalCrossfeedGridDb,
  };
  ctx.window = ctx;
  ctx.globalThis = ctx;
  vm.createContext(ctx);
  for (const f of ["tests/reference/targets-and-state.js", "tests/reference/brir-fft-and-parsers.js", "tests/reference/calculation-engine.js"]) {
    vm.runInContext(fs.readFileSync(path.join(ROOT, f), "utf8"), ctx, { filename: f });
  }
  GRID_SIZE_REF = vm.runInContext("GRID_SIZE", ctx);
  freqGridRef = vm.runInContext("freqGrid", ctx);
  ctx.__state = vm.runInContext("state", ctx);
  ctx.__targets = vm.runInContext("SPEAKER_TARGETS", ctx);
  ctx.__recalc = vm.runInContext("recalculateAll", ctx);
  return ctx;
}

// --- Rust analyze_chain call -----------------------------------------------------
function runRustChain(ctx, { needPreapo, wantPaths }) {
  const st = ctx.__state;
  const n = GRID_SIZE_REF;
  const grid = (arr) => { const p = allocF64(arr); return p; };
  const free = (p, len) => ex.free_bytes(p, Math.max(8, len * 8));
  const allocs = [];
  const A = (arr) => { const p = grid(arr); allocs.push([p, Math.max(8, arr.length * 8)]); return p; };
  const presetJson = st.preset ? new TextEncoder().encode(JSON.stringify(st.preset)) : new Uint8Array(0);
  const apoJson = st.apoOverlay ? new TextEncoder().encode(JSON.stringify(st.apoOverlay)) : new Uint8Array(0);
  const presetPtr = presetJson.length ? (() => { const p = ex.alloc_bytes(presetJson.length); new Uint8Array(ex.memory.buffer, p, presetJson.length).set(presetJson); allocs.push([p, presetJson.length]); return p; })() : 0;
  const apoPtr = apoJson.length ? (() => { const p = ex.alloc_bytes(apoJson.length); new Uint8Array(ex.memory.buffer, p, apoJson.length).set(apoJson); allocs.push([p, apoJson.length]); return p; })() : 0;
  let spPtr = 0;
  if (st.brirLoaded && st.brirGridSpectra) {
    const sp = st.brirGridSpectra;
    const packed = new Float64Array(12 * n);
    const order = [sp.LL.re, sp.LL.im, sp.LL.magSq, sp.LR.re, sp.LR.im, sp.LR.magSq,
      sp.RL.re, sp.RL.im, sp.RL.magSq, sp.RR.re, sp.RR.im, sp.RR.magSq];
    order.forEach((a, i) => packed.set(a, i * n));
    spPtr = A(packed);
  }
  const spec = ctx.__targets[st.speakerTargetId] || ctx.__targets.olive_all;
  let tKind = 2, tSlope = 0, tFP = 0, tDP = 0, tN = 0;
  if (!spec.points && spec.evalAt) {
    const v1000 = spec.evalAt(1000);
    const v20000 = spec.evalAt(20000);
    if (v1000 === 0 && v20000 === 0) tKind = 0;
    else { tKind = 1; tSlope = v20000 / Math.log2(20); }
  } else if (spec.points) {
    tFP = A(Float64Array.from(spec.points.map((p) => p.f)));
    tDP = A(Float64Array.from(spec.points.map((p) => p.db)));
    tN = spec.points.length;
  }
  const outBufs = {};
  const mkOut = (key, len) => { const p = ex.alloc_bytes(len * 8); allocs.push([p, len * 8]); outBufs[key] = p; return p; };
  const metaP = mkOut("meta", 8);
  // Surround aggregate staging (mirrors pool wrapper).
  let surrMode = 0, surrPtr = 0, surrNormSq = 0, surrAgg = null;
  if (st.upmix71?.enabled) {
    surrMode = 1;
    try { surrAgg = ctx.computeUpmix71AggregateSpectra?.(); } catch (_) { surrAgg = null; }
    if (surrAgg?.magSqL && surrAgg?.magSqR) {
      const packedS = new Float64Array(2 * n);
      packedS.set(surrAgg.magSqL.subarray(0, n), 0);
      packedS.set(surrAgg.magSqR.subarray(0, n), n);
      surrPtr = A(packedS);
      surrNormSq = Number(surrAgg.normSq) || 0;
      surrMode = 2;
    }
  }
  const anchorMode = st.anchorMode === "linked" ? 1 : st.anchorMode === "independent" ? 2 : 0;
  const sumMode = st.brirSumMode === "ipsi" ? 1 : st.brirSumMode === "coherent" ? 2 : 0;
  const rc = ex.analyze_chain(
    A(Float64Array.from(freqGridRef)), n,
    A(Float64Array.from(st.iemPointsL.map((p) => p.f))), A(Float64Array.from(st.iemPointsL.map((p) => p.db))), st.iemPointsL.length,
    A(Float64Array.from(st.iemPointsR.map((p) => p.f))), A(Float64Array.from(st.iemPointsR.map((p) => p.db))), st.iemPointsR.length,
    st.sampleRate || 48000, st.smoothOctaves, st.smoothDomain === "power" ? 1 : 0, anchorMode, st.offsetTrimDb || 0,
    presetPtr, presetJson.length, apoPtr, apoJson.length,
    st.brirLoaded ? 1 : 0, sumMode, st.brirNorm1k ? 1 : 0, st.dwPercent || 0,
    spPtr,
    tKind, tSlope, tFP, tDP, tN,
    needPreapo ? 1 : 0, wantPaths ? 1 : 0,
    mkOut("baseL", n), mkOut("baseR", n), mkOut("netL", n), mkOut("netR", n),
    mkOut("finalL", n), mkOut("finalR", n), mkOut("target", n),
    needPreapo ? mkOut("preApoR", n) : 0,
    wantPaths ? mkOut("paths", 4 * n) : 0,
    metaP, 0, 0,
    surrMode, surrPtr, surrNormSq
  );
  const read = (key, len) => Float64Array.from(new Float64Array(ex.memory.buffer, outBufs[key], len));
  const result = rc === 1 ? {
    baseL: read("baseL", n), baseR: read("baseR", n), netDspL: read("netL", n), netDspR: read("netR", n),
    finalL: read("finalL", n), finalR: read("finalR", n), targetCurve: read("target", n),
    meta: read("meta", 8),
    preApoR: needPreapo ? read("preApoR", n) : null,
    paths: wantPaths ? read("paths", 4 * n) : null,
    surroundDf: (() => {
      if (!surrAgg?.avgMagSq) return null;
      try {
        const nSqA = surrAgg.avgNormSq ?? surrAgg.normSq;
        const arr = new Float64Array(n);
        for (let i = 0; i < n; i++) arr[i] = 10.0 * Math.log10(Math.max(1e-30, surrAgg.avgMagSq[i] * nSqA));
        return { avg: applyOctaveSmoothingWasm(arr, st.smoothOctaves, st.smoothDomain) || arr };
      } catch (_) { return null; }
    })(),
  } : { rc };
  for (const [p, bytes] of allocs) try { ex.free_bytes(p, bytes); } catch {}
  return result;
}

// Frozen JS-math golden (captured from the former JS recalculateAll
// before its deletion; regenerate only by restoring that math — the
// Rust path must match these values, never the reverse).
const GOLDEN = JSON.parse(fs.readFileSync(new URL("./analyze-chain-golden.json", import.meta.url), "utf8"));
function compareFixture(name, ctx, opts) {
  const g = GOLDEN[name];
  if (!g) { check(`B5 ${name}`, false, "no golden fixture"); return; }
  const js = {
    baseL: g.baseL, baseR: g.baseR, netDspL: g.netDspL, netDspR: g.netDspR,
    finalL: g.finalL, finalR: g.finalR, targetCurve: g.targetCurve,
    preApoR: g.preApoR, brirPaths: g.brirPaths,
    surroundDf: g.surroundDfAvg ? { avg: g.surroundDfAvg } : null,
    targetRmseDb: g.targetRmseDb, targetMatchPct: g.targetMatchPct,
  };
  const rust = runRustChain(ctx, opts);
  if (rust.rc !== undefined) { check(`B5 ${name}`, false, `rust rc=${rust.rc}`); return; }
  const T = 1e-9;
  const diffs = {
    baseL: maxAbsDiff(js.baseL, rust.baseL), baseR: maxAbsDiff(js.baseR, rust.baseR),
    netDspL: maxAbsDiff(js.netDspL, rust.netDspL), netDspR: maxAbsDiff(js.netDspR, rust.netDspR),
    finalL: maxAbsDiff(js.finalL, rust.finalL), finalR: maxAbsDiff(js.finalR, rust.finalR),
    targetCurve: maxAbsDiff(js.targetCurve, rust.targetCurve),
  };
  if (opts.needPreapo) diffs.preApoR = maxAbsDiff(js.preApoR, rust.preApoR);
  if (js.surroundDf?.avg || rust.surroundDf?.avg) {
    diffs.surroundDfAvg = maxAbsDiff(js.surroundDf?.avg, rust.surroundDf?.avg);
  }
  if (opts.wantPaths && js.brirPaths) {
    for (const [i, k] of ["LL", "LR", "RL", "RR"].entries()) {
      diffs[`path${k}`] = maxAbsDiff(js.brirPaths[k], rust.paths.subarray(i * 1024, (i + 1) * 1024));
    }
  }
  const worst = Math.max(...Object.values(diffs));
  const metaOk = Math.abs(rust.meta[0] - js.targetRmseDb) <= T && Math.abs(rust.meta[1] - js.targetMatchPct) <= T;
  check(`B5 ${name}`, worst <= T && metaOk,
    `worst=${worst.toExponential(2)} rmse js=${js.targetRmseDb} rust=${rust.meta[0]} match js=${js.targetMatchPct.toFixed(4)} rust=${rust.meta[1].toFixed(4)} counts=${rust.meta[2]}/${rust.meta[3]} norm=${rust.meta[6]}`);
}

function syntheticSpectra(n, seed) {
  let s = seed;
  const rnd = () => { s = (s * 1103515245 + 12345) & 0x7fffffff; return s / 0x40000000 - 1; };
  const ch = (e0) => {
    const re = new Float64Array(n), im = new Float64Array(n), ms = new Float64Array(n);
    for (let i = 0; i < n; i++) {
      const e = e0 * Math.exp(-i / 700) * (0.7 + 0.3 * Math.sin(i * 0.01));
      const ph = rnd() * Math.PI;
      ms[i] = e;
      re[i] = Math.sqrt(e) * Math.cos(ph);
      im[i] = Math.sqrt(e) * Math.sin(ph);
    }
    return { re, im, magSq: ms };
  };
  return { LL: ch(1.0), LR: ch(0.3), RL: ch(0.4), RR: ch(0.9) };
}

const peqStage = (bands, extra = {}) => {
  const parameters = { mg: extra.mg || 0 };
  bands.forEach((b, i) => {
    parameters[`e${i}`] = true;
    parameters[`t${i}`] = b.t || "pk";
    parameters[`f${i}`] = b.f;
    parameters[`g${i}`] = b.g ?? 0;
    parameters[`q${i}`] = b.q ?? 1.4;
  });
  return { name: "15Band PEQ", enabled: true, channel: extra.channel || "BOTH", parameters };
};

// F1: preset-only chain (no IEM load beyond unity default, no BRIR).
{
  const ctx = makeJsContext();
  const st = ctx.__state;
  st.sampleRate = 48000; st.smoothOctaves = 1 / 3; st.smoothDomain = "power";
  st.speakerTargetId = "olive_all"; st.anchorMode = "independent"; st.offsetTrimDb = 0;
  st.preset = { name: "F1", pipeline: [
    { name: "Volume", enabled: true, parameters: { vl: -3 } },
    { name: "Tilt EQ", enabled: true, parameters: { f0: 1000, sl: 2.5 } },
    { name: "Crossfeed Filter", enabled: true, parameters: { lv: -7.8, dl: 0.3, lf: 634 } },
    peqStage([{ f: 1000, g: 6 }, { t: "ls", f: 200, g: 4 }, { t: "hp", f: 40, g: 0 }, { f: 8000, g: -3, q: 0.9 }], { mg: -1 }),
    { name: "Section", enabled: false, parameters: {} },
    peqStage([{ f: 500, g: 9 }]),
    { name: "Section", enabled: true, parameters: {} },
    { name: "Stereo Balance", enabled: true, parameters: { bl: 0.3 } },
  ] };
  st.apoOverlay = { enabled: false, preampDb: 0, filters: [] };
  st.brirLoaded = false; st.brirGridSpectra = null;
  st.visibleCurves.preEqChain = false; st.visibleCurves.brirPaths = false;
  compareFixture("F1 preset-only", ctx, { needPreapo: false, wantPaths: false });
}

// F2: IEM curves, logdb smoothing, linked anchor, tilt target, L/R PEQs.
{
  const ctx = makeJsContext();
  const st = ctx.__state;
  const mkPts = (base, wobble) => Array.from({ length: 24 }, (_, i) => {
    const f = 20 * Math.pow(1000, i / 23);
    return { f, db: base + wobble * Math.sin(i * 1.7) };
  });
  st.iemLoaded = true; st.iemLabel = "F2-fixture";
  st.iemPointsL = mkPts(2, 3); st.iemPointsR = mkPts(-1, 1.5);
  st.sampleRate = 44100; st.smoothOctaves = 0.5; st.smoothDomain = "logdb";
  st.speakerTargetId = "tilt1db"; st.anchorMode = "linked"; st.offsetTrimDb = 1.25;
  st.preset = { name: "F2", pipeline: [
    peqStage([{ f: 3000, g: 5, q: 2 }], { channel: "L" }),
    peqStage([{ t: "hs", f: 9000, g: -4 }], { channel: "R" }),
  ] };
  st.apoOverlay = { enabled: false, preampDb: 0, filters: [] };
  st.brirLoaded = false;
  st.visibleCurves.preEqChain = false; st.visibleCurves.brirPaths = false;
  compareFixture("F2 iem+logdb+tilt-target", ctx, { needPreapo: false, wantPaths: false });
}

// F3: BRIR coherent + preset IR params (preset mode), preApo + paths.
{
  const ctx = makeJsContext();
  const st = ctx.__state;
  st.sampleRate = 48000; st.smoothOctaves = 1 / 6; st.smoothDomain = "power";
  st.speakerTargetId = "harman"; st.anchorMode = "independent";
  st.brirLoaded = true; st.brirGridSpectra = syntheticSpectra(GRID_SIZE_REF, 777);
  st.brirSumMode = "coherent"; st.brirNorm1k = true; st.dwPercent = 30;
  st.preset = { name: "F3", pipeline: [
    { name: "IR Reverb", enabled: true, parameters: { dw: -15, de: true, dl: 0 } },
    peqStage([{ f: 1200, g: 3 }], { mg: 2 }),
  ] };
  st.apoOverlay = { enabled: false, preampDb: 0, filters: [] };
  st.visibleCurves.preEqChain = true; st.visibleCurves.brirPaths = true;
  compareFixture("F3 brir-coherent-preset-ir", ctx, { needPreapo: true, wantPaths: true });
}

// F4: BRIR local mode (no preset), ipsi, APO overlay incl. channel-less
// filter (applies nowhere but must not count), raw anchor, no smoothing.
{
  const ctx = makeJsContext();
  const st = ctx.__state;
  st.sampleRate = 48000; st.smoothOctaves = 0; st.smoothDomain = "power";
  st.speakerTargetId = "toole"; st.anchorMode = "raw"; st.offsetTrimDb = 0;
  st.preset = null;
  st.brirLoaded = true; st.brirGridSpectra = syntheticSpectra(GRID_SIZE_REF, 4242);
  st.brirSumMode = "ipsi"; st.brirNorm1k = false; st.dwPercent = 40;
  st.apoOverlay = { enabled: true, preampDb: -2.5, filters: [
    { enabled: true, type: "pk", f0: 2500, gainDb: 4, q: 1.2, channel: "BOTH" },
    { enabled: true, type: "hs", f0: 10000, gainDb: -5, q: 0.7, channel: "L" },
    { enabled: true, type: "lp", f0: 18000, gainDb: 0, q: 0.7, channel: "R" },
    { enabled: true, type: "pk", f0: 700, gainDb: 3, q: 1, channel: undefined },
    { enabled: false, type: "pk", f0: 700, gainDb: 3, q: 1, channel: "BOTH" },
  ] };
  st.visibleCurves.preEqChain = false; st.visibleCurves.brirPaths = false;
  compareFixture("F4 brir-local+apo", ctx, { needPreapo: false, wantPaths: false });
}

// F5: surround graph mode — aggregate BRIR replaces fold, L/R PEQ +
// Crossfeed + Balance relocate post-BRIR, surroundDf curve present.
{
  const ctx = makeJsContext();
  const st = ctx.__state;
  const n = GRID_SIZE_REF;
  const mkMag = (base, decay) => Float64Array.from({ length: n }, (_, i) => base * Math.exp(-i / decay) * (1 + 0.1 * Math.sin(i * 0.02)));
  const agg = {
    magSqL: mkMag(0.8, 500), magSqR: mkMag(0.6, 650),
    avgMagSq: mkMag(0.4, 800), normSq: 0.7, avgNormSq: 0.9,
  };
  ctx.isUpmix71PostStage = (s) => {
    if (!s || !s.enabled) return false;
    if (s.name === "15Band PEQ" || s.name === "PEQ") return s.channel === "L" || s.channel === "R";
    return s.name === "Stereo Balance" || s.name === "Stereo Blend" || s.name === "Crossfeed Filter";
  };
  ctx.computeUpmix71AggregateSpectra = () => agg;
  // Transcribed from js/briq-surround.js applyUpmix71SurroundToArrays.
  ctx.applyUpmix71SurroundToArrays = (arrL, arrR) => {
    const a = ctx.computeUpmix71AggregateSpectra();
    if (!a) return false;
    for (let i = 0; i < n; i++) {
      arrL[i] += 10.0 * Math.log10(Math.max(1e-30, a.magSqL[i] * a.normSq));
      arrR[i] += 10.0 * Math.log10(Math.max(1e-30, a.magSqR[i] * a.normSq));
    }
    return true;
  };
  st.sampleRate = 48000; st.smoothOctaves = 1 / 6; st.smoothDomain = "power";
  st.speakerTargetId = "olive_all"; st.anchorMode = "linked"; st.offsetTrimDb = 0.5;
  st.upmix71 = { enabled: true };
  st.brirLoaded = true; st.brirGridSpectra = syntheticSpectra(n, 99);
  st.brirSumMode = "power"; st.brirNorm1k = true; st.dwPercent = 100;
  st.preset = { name: "F5", pipeline: [
    { name: "Volume", enabled: true, parameters: { vl: -1 } },
    { name: "IR Reverb", enabled: true, parameters: { dw: -15, de: true, dl: 0 } },
    peqStage([{ f: 2000, g: 4 }], { channel: "L" }),
    { name: "Crossfeed Filter", enabled: true, parameters: { lv: -12, dl: 0.3, lf: 700 } },
    { name: "Stereo Balance", enabled: true, parameters: { bl: -0.25 } },
    peqStage([{ f: 500, g: 2 }], { mg: 1 }),
  ] };
  st.apoOverlay = { enabled: false, preampDb: 0, filters: [] };
  st.visibleCurves.preEqChain = true; st.visibleCurves.brirPaths = false;
  compareFixture("F5 surround-aggregate+post", ctx, { needPreapo: true, wantPaths: false });
}

// ===========================================================================
// Part 2: app-core ports (parsers, mushra, corrections, exporters, undo).
// JS references are the original functions loaded from the page scripts
// into a stubbed vm context where they are standalone; inline blocks
// (streamline partition/collect, export handlers, undo poll/persist
// planning) are transcribed 1:1 from the JS source and marked as such.
// ===========================================================================
{
  const appBytes = fs.readFileSync(path.join(ROOT, "vendor", "app-core", "app-core.wasm"));
  const { instance: appInst } = await WebAssembly.instantiate(appBytes, {});
  const xa = appInst.exports;
  const aAlloc = (bytes) => {
    const p = xa.alloc_bytes(Math.max(8, bytes.length));
    new Uint8Array(xa.memory.buffer, p, bytes.length).set(bytes);
    return p;
  };
  const enc = (s) => { const b = new TextEncoder().encode(s); return { p: aAlloc(b), len: b.length }; };
  const encJson = (v) => enc(JSON.stringify(v));
  const callText = (fn, args) => {
    const need = fn(...args, 0, 0);
    if (!(need > 0)) return { need, text: null };
    const op = xa.alloc_bytes(need);
    const got = fn(...args, op, need);
    return { need, text: new TextDecoder().decode(new Uint8Array(xa.memory.buffer, op, got)) };
  };
  const callJson = (fn, args) => {
    const r = callText(fn, args);
    return r.text === null ? r : { ...r, value: JSON.parse(r.text) };
  };
  const canon = (v) => {
    if (Array.isArray(v)) return `[${v.map(canon).join(",")}]`;
    if (v && typeof v === "object") return `{${Object.keys(v).sort().map((k) => `${JSON.stringify(k)}:${canon(v[k])}`).join(",")}}`;
    return JSON.stringify(v);
  };
  const deepEqC = (a, b) => canon(a) === canon(b);
  const approxArr = (a, b, tol) => a.length === b.length && a.every((x, i) => Math.abs(x - b[i]) <= tol);

  // Stubbed JS context with the page scripts that define standalone fns.
  const elStub = () => ({
    classList: { toggle() {}, add() {}, remove() {}, contains: () => false },
    style: {}, dataset: {}, textContent: "", innerHTML: "", value: "", checked: false,
    addEventListener() {}, appendChild() {}, remove() {}, click() {},
    querySelector: () => null, querySelectorAll: () => [],
  });
  const jctx = {
    console, setTimeout, clearTimeout, setInterval: () => 0, clearInterval() {},
    document: {
      getElementById: () => elStub(), createElement: () => elStub(), addEventListener() {},
      querySelectorAll: () => [], body: elStub(), documentElement: { getAttribute: () => "dark" },
    },
    localStorage: { getItem: () => null, setItem() {}, removeItem() {} },
    performance: { now: () => Date.now() },
    navigator: { mediaDevices: {} },
    location: { href: "http://localhost/" },
    URL, Blob, File, Event, structuredClone,
    showToast() {}, syncSlotCardVisuals() {}, renderPeqWorkbench() {}, renderUtilityPipelineList() {},
    recalculateAll() {}, analyzeBrirSpectraAndTelemetry() {}, scheduleAudioDspUpdate() {},
    renderCanvas() {}, preserveScrollDuringStructuralRender: (fn) => fn(),
  };
  jctx.window = jctx;
  jctx.globalThis = jctx;
  vm.createContext(jctx);
  const loadJs = (f) => {
    try { vm.runInContext(fs.readFileSync(path.join(ROOT, f), "utf8"), jctx, { filename: f }); }
    catch (e) { console.log(`  (load ${f}: ${e.message?.slice(0, 80)} — continuing)`); }
  };
  loadJs("tests/reference/targets-and-state.js");
  loadJs("tests/reference/brir-fft-and-parsers.js");
  loadJs("tests/reference/mushra-loudness-and-generation.js");
  // js/peq-workbench.js deleted in R7 (handlers in ui-core peq_handlers.rs);
  // findMainCorrectionsRange is transcribed inline at its use site below.
  const jfn = (name) => vm.runInContext(name, jctx);
  const jstate = jfn("state");

  // ---- parsers: IEM text -------------------------------------------------
  {
    const parseIemJs = jfn("parseCompensatedIemText");
    const both = "# comment\n20 1.5 2.5\n100,-1,0.5\n1000 0 0\nbad line\n20000 -3 -2\n";
    const single = "20 1.5\n100 -1\n1000 0\n20000 -3\n";
    const pairs = (pts) => pts.map((p) => [p.f, p.db]);
    for (const [name, text, ch, code] of [
      ["iem 3col BOTH", both, "BOTH", 0],
      ["iem 1col BOTH", single, "BOTH", 0],
      ["iem 1col L", single, "L", 1],
      ["iem 1col R", single, "R", 2],
    ]) {
      jstate.iemPointsL = []; jstate.iemPointsR = [];
      parseIemJs(text, ch, "lbl");
      const jsLeft = jstate.iemPointsL, jsRight = jstate.iemPointsR, jsLoaded = jstate.iemLoaded;
      const e = enc(text);
      const rust = callJson(xa.parse_iem_json, [e.p, e.len, code]);
      const expectRight = code === 1 ? null : pairs(jsRight);
      const expectLeft = code === 2 ? null : pairs(jsLeft);
      check(`parsers ${name}`,
        jsLoaded === true && deepEqC(rust.value?.left, expectLeft) && deepEqC(rust.value?.right, expectRight),
        `rust=${JSON.stringify(rust.value)}`);
    }
    const e = enc("only one row\n");
    const bad = xa.parse_iem_json(e.p, e.len, 0, 0, 0);
    check("parsers iem <2 rows -> -1", bad === -1, `rc=${bad}`);
  }

  // ---- parsers: APO text ---------------------------------------------------
  {
    const parseApoJs = jfn("parseEqualizerApoText");
    const text = [
      "# comment",
      "Preamp: -3.5 dB",
      "Preamp: +1 dB",
      "Channel: L",
      "Filter 1: ON PK Fc 1000 Hz Gain 6 dB Q 1.41",
      "Filter 2: OFF LPQ Fc 200 Hz Q 0.7071 # trailing",
      "Channel: RIGHT",
      "Filter: ON HighShelf Fc 10000 Hz Gain -4 dB",
      "garbage line",
      "Filter 9: ON PK Fc 500.25 Hz Gain -2.5 dB Q 2",
    ].join("\n");
    parseApoJs(text, "F.txt");
    const jsOverlay = jstate.apoOverlay;
    const e = enc(text);
    const rust = callJson(xa.parse_apo_json, [e.p, e.len]);
    const strip = (arr) => (arr || []).map(({ id, ...rest }) => rest);
    check("parsers apo text",
      rust.value?.preampDb === jsOverlay.preampDb && deepEqC(strip(rust.value?.filters), strip(jsOverlay.filters)),
      `rust=${JSON.stringify(rust.value)} js=${JSON.stringify(jsOverlay)}`);
  }

  // ---- parsers: PEQ normalize + preset load --------------------------------
  {
    const normalizeJs = jfn("normalizePeqStageParameters");
    const stage = { name: "15Band PEQ", enabled: true, parameters: { mg: "x", e0: true, t0: "ls", f0: 333 } };
    const jsStage = JSON.parse(JSON.stringify(stage));
    normalizeJs(jsStage);
    const e = encJson(stage);
    const rustStage = callJson(xa.normalize_peq_json, [e.p, e.len]);
    check("parsers normalize_peq", deepEqC(rustStage.value, jsStage), `rust=${canon(rustStage.value).slice(0, 200)}`);

    const loadJsFn = jfn("loadEffeTunePresetObject");
    jstate.brirLoaded = false;
    const presetIn = {
      name: "OraclePreset",
      pipeline: [
        { name: "Volume", parameters: { vl: -2 } },
        { name: "15Band PEQ", parameters: { e0: true, t0: "hs", f0: 9000, g0: -4, q0: 0.7 } },
        { name: "IR Reverb", enabled: true, parameters: { dw: 99, dl: 0 } },
        { name: "IR Reverb", enabled: false, parameters: { dw: -200 } },
      ],
    };
    loadJsFn(JSON.parse(JSON.stringify(presetIn)), "Oracle.effetune_preset");
    const jsPreset = jstate.preset;
    const ep = encJson(presetIn);
    const rustWrap = callJson(xa.preset_load_json, [ep.p, ep.len]);
    check("parsers preset_load", deepEqC(rustWrap.value?.preset, jsPreset) && rustWrap.value?.repairedLegacyIrDw === true,
      `repaired=${rustWrap.value?.repairedLegacyIrDw}`);
  }

  // ---- parsers: auditory window + helpers ----------------------------------
  {
    const winJs = jfn("applyAuditoryWindow");
    let seed = 7;
    const rnd = () => { seed = (seed * 1103515245 + 12345) & 0x7fffffff; return (seed / 0x40000000 - 1); };
    const samples = Float64Array.from({ length: 5000 }, () => rnd());
    for (const [modeName, modeCode] of [["full", 0], ["20ms", 1], ["50ms", 2]]) {
      const expected = winJs(samples, 48000, modeName);
      const iP = aAlloc(new Uint8Array(new Float64Array(samples).buffer));
      const oP = xa.alloc_bytes(samples.length * 8);
      const rc = xa.auditory_window(iP, samples.length, 48000, modeCode, oP);
      const got = new Float64Array(xa.memory.buffer, oP, samples.length);
      check(`parsers auditory_window ${modeName}`, rc === 1 && approxArr([...got], [...expected], 1e-12),
        `maxDiff=${maxAbsDiff(got, expected).toExponential(2)}`);
    }
    const np2 = { 0: 1, 1: 1, 5: 8, 1024: 1024, 1025: 2048 };
    check("parsers next_power_of_2", Object.entries(np2).every(([n, w]) => xa.next_power_of_2(Number(n)) === w));
    check("parsers wav_layout_code", xa.wav_layout_code(1) === 1 && xa.wav_layout_code(2) === 2 && xa.wav_layout_code(4) === 4 && xa.wav_layout_code(8) === 4);
  }

  // ---- mushra: RNG/shuffle/score/bs1770/biquad/specs/clone+append ----------
  {
    const rngJs = jfn("mushraSeededRng");
    const shuffleJs = jfn("mushraShuffleInPlace");
    for (const seedStr of ["test", "olive", "", "seed-42-ü"]) {
      const r = rngJs(seedStr);
      const expected = [r(), r(), r(), r(), r()];
      const e = enc(seedStr);
      const oP = xa.alloc_bytes(40);
      const n = xa.mushra_rng_values(e.p, e.len, 5, oP);
      const got = [...new Float64Array(xa.memory.buffer, oP, 5)];
      check(`mushra rng "${seedStr}"`, n === 5 && approxArr(got, expected, 0), `got=${got} want=${expected}`);
      const arr = Array.from({ length: 10 }, (_, i) => i);
      shuffleJs(arr, rngJs(seedStr));
      const o2 = xa.alloc_bytes(40);
      xa.mushra_shuffle_indices(10, e.p, e.len, o2);
      const perm = [...new Uint32Array(xa.memory.buffer, o2, 10)];
      check(`mushra shuffle "${seedStr}"`, deepEqC(perm, arr), `got=${perm} want=${arr}`);
    }
    const labelJs = jfn("getMushraScoreBandLabel");
    const labelToCode = { Excellent: 0, Good: 1, Fair: 2, Poor: 3, Bad: 4 };
    check("mushra score bands",
      [100, 80, 79.9, 60, 59.9, 40, 39.9, 20, 19.9, 0].every((s) => xa.mushra_score_band(s) === labelToCode[labelJs(s).label]));

    const kJs = jfn("computeItuBs1770KWeightingCoeffs");
    for (const fsRate of [48000, 44100, 96000]) {
      const expected = kJs(fsRate);
      const rust = callJson(xa.mushra_k_coeffs_json, [fsRate]).value;
      let ok = true;
      for (const stage of ["s1", "s2"]) for (const k of ["b0", "b1", "b2", "a1", "a2"]) {
        if (Math.abs(rust[stage][k] - expected[stage][k]) > 1e-12) ok = false;
      }
      check(`mushra bs1770 @${fsRate}`, ok, `s1=(${rust?.s1?.b0},${rust?.s2?.b0})`);
    }

    const bqJs = jfn("applyBiquadBuffer");
    const src = Float64Array.from({ length: 1000 }, (_, i) => Math.sin(i * 0.01) * 0.5);
    const dstJs = new Float64Array(1000);
    const coeffs = { b0: 0.2, b1: 0.4, b2: 0.2, a1: -1.1, a2: 0.3 };
    bqJs(src, dstJs, coeffs);
    const sP = aAlloc(new Uint8Array(new Float64Array(src).buffer));
    const dP = xa.alloc_bytes(8000);
    const cP = aAlloc(new Uint8Array(new Float64Array([coeffs.b0, coeffs.b1, coeffs.b2, coeffs.a1, coeffs.a2]).buffer));
    const rc = xa.mushra_apply_biquad(sP, dP, 1000, cP);
    const got = new Float64Array(xa.memory.buffer, dP, 1000);
    check("mushra apply_biquad", rc === 1 && approxArr([...got], [...dstJs], 1e-15), `maxDiff=${maxAbsDiff(got, dstJs).toExponential(2)}`);

    const specsJs = jfn("buildMushraEqVariantSpecs");
    const pick = (arr) => arr.map(({ id, name, description, profile }) => ({ id, name, description, profile }));
    for (const [name, metrics, pf, pc] of [
      ["peaked", { maxOver: 2.2, maxOverFreq: 5600 }, 5600, -1.5],
      ["default", { maxOver: 0.5, maxOverFreq: 0 }, 7800, -2.8],
    ]) {
      jctx.analyzePresetMetrics = () => metrics;
      const jsSpecs = pick(specsJs({ name: "Ref", pipeline: [] }));
      const need = xa.mushra_variant_specs_json(pf, pc, 0, 0);
      const op = xa.alloc_bytes(need);
      xa.mushra_variant_specs_json(pf, pc, op, need);
      const rustSpecs2 = JSON.parse(new TextDecoder().decode(new Uint8Array(xa.memory.buffer, op, need)));
      check(`mushra variant specs ${name}`, deepEqC(rustSpecs2, jsSpecs),
        `js=${canon(jsSpecs).slice(0, 160)} rust=${canon(rustSpecs2).slice(0, 160)}`);
    }
    jctx.analyzePresetMetrics = jfn("analyzePresetMetrics");

    const cloneJs = jfn("clonePresetClean");
    const appendJs = jfn("appendTuningSectionToPreset");
    const refPreset = { name: "Ref", pipeline: [{ name: "Volume", enabled: true, parameters: { vl: -1 } }] };
    const bands = [{ t: "ls", f: 90, g: 2, q: 0.8 }, { t: "pk", f: 3000, g: -3, q: 1.2 }];
    const jsAppended = appendJs(cloneJs(JSON.parse(JSON.stringify(refPreset))), "Tuned", JSON.parse(JSON.stringify(bands)));
    const ep = encJson({ preset: refPreset, sectionTitle: "Tuned", bands });
    const rustAppended = callJson(xa.mushra_append_tuning_json, [ep.p, ep.len]);
    check("mushra clone+append tuning", deepEqC(rustAppended.value, jsAppended),
      `rust=${canon(rustAppended.value).slice(0, 200)}`);
    const ec = encJson(null);
    const rustClone = callJson(xa.mushra_clone_preset_json, [ec.p, 0]);
    const jsClone = cloneJs(null);
    check("mushra clone null", deepEqC(rustClone.value, jsClone));
  }

  // ---- corrections: range/partition/collect/write-plan ---------------------
  {
    // Transcribed from former js/peq-workbench.js:470-489 (now Rust ui-core).
    const rangeJs = () => {
      const pipe0 = jstate.preset?.pipeline;
      if (!Array.isArray(pipe0)) return null;
      const isMc = (stage) => {
        if (!stage || stage.name !== "Section") return false;
        const title = String(stage.parameters?.cm || "").trim().toLowerCase();
        return title === "main corrections" || title === "main correction";
      };
      const sectionIdx = pipe0.findIndex(isMc);
      if (sectionIdx < 0) return null;
      let endIdx = pipe0.length;
      for (let i = sectionIdx + 1; i < pipe0.length; i++) {
        if (pipe0[i].name === "Section") { endIdx = i; break; }
      }
      return { sectionIdx, startIdx: sectionIdx + 1, endIdx };
    };
    const pipe = [
      { name: "Volume", enabled: true, parameters: {} },
      { name: "Section", enabled: true, parameters: { cm: " Main Corrections " } },
      peqStage([{ f: 300, g: 3 }]),
      peqStage([{ f: 4000, g: 2 }], { channel: "L" }),
      { name: "Section", enabled: true, parameters: { cm: "Other" } },
      peqStage([{ f: 500, g: 1 }]),
    ];
    // Normalize stereo stages like streamline does before partitioning.
    const normalizeJs = jfn("normalizePeqStageParameters");
    for (const s of pipe) if (s.name === "15Band PEQ" && s.channel !== "L" && s.channel !== "R") normalizeJs(s);
    const ep = encJson(pipe);
    const rustRange = callJson(xa.corrections_range_json, [ep.p, ep.len]).value;
    jstate.preset = { pipeline: pipe };
    const jsRange = rangeJs();
    check("corrections range", deepEqC(rustRange, jsRange), `rust=${JSON.stringify(rustRange)} js=${JSON.stringify(jsRange)}`);

    // Transcribed streamline partition (js/main-corrections.js:44-75).
    const NON_GAIN = new Set(["lp", "hp", "bp", "no", "notch", "ap"]);
    const stereoIdx = [];
    pipe.forEach((s, i) => {
      if ((s.name === "15Band PEQ" || s.name === "PEQ") && s.channel !== "L" && s.channel !== "R") stereoIdx.push(i);
    });
    const jsPartition = (indices) => {
      let lockedCount = 0;
      const mutableSlots = [], freeSlots = [], broadBands = [];
      for (const sIdx of indices) {
        const p = pipe[sIdx].parameters;
        for (let b = 0; b < 15; b++) {
          const enabled = !!p[`e${b}`];
          const type = (p[`t${b}`] || "pk").toLowerCase();
          const freq = Number(p[`f${b}`]) || 1000;
          const gain = Number(p[`g${b}`]) || 0;
          const q = Number(p[`q${b}`]) || 1.0;
          const isHighFreqSpecific = freq >= 4000 || (freq >= 2000 && Math.abs(gain) >= 6.0);
          if (!enabled) freeSlots.push({ stageIdx: sIdx, bandIdx: b });
          else if (q > 3.0 || isHighFreqSpecific || NON_GAIN.has(type)) lockedCount++;
          else {
            mutableSlots.push({ stageIdx: sIdx, bandIdx: b });
            broadBands.push({
              t: type === "ls" || type === "hs" ? type : "pk",
              f: Math.max(20, Math.min(6000, freq)),
              g: Math.max(-18, Math.min(18, gain)),
              q: Math.max(0.5, Math.min(2.5, q)),
            });
          }
        }
      }
      return { lockedCount, mutableSlots, freeSlots, broadBands };
    };
    // Add locked/mutable flavor to the first stereo stage.
    const p0 = pipe[2].parameters;
    p0.e0 = true; p0.t0 = "pk"; p0.f0 = 1000; p0.g0 = 3; p0.q0 = 8;      // locked (Q>3)
    p0.e1 = true; p0.t1 = "hp"; p0.f1 = 40; p0.g1 = 0; p0.q1 = 0.7;      // locked (non-gain)
    p0.e2 = true; p0.t2 = "ls"; p0.f2 = 90; p0.g2 = 25; p0.q2 = 3;       // mutable (clamped)
    p0.e3 = true; p0.t3 = "pk"; p0.f3 = 5000; p0.g3 = 2; p0.q3 = 1;      // locked (>=4k)
    const ep2 = encJson(pipe);
    const ei = encJson(stereoIdx);
    const rustPart = callJson(xa.corrections_partition_json, [ep2.p, ep2.len, ei.p, ei.len]).value;
    const jsPart = jsPartition(stereoIdx);
    check("corrections partition", deepEqC(rustPart, jsPart), `rust=${canon(rustPart).slice(0, 200)}`);

    // Transcribed consolidation collect (js/main-corrections.js:240-256,
    // enabled stereo stages only per :227-233).
    const enabledStereo = stereoIdx.filter((i) => pipe[i].enabled);
    const jsCollect = (indices) => {
      const gainBands = [], nonGainBands = [];
      for (const sIdx of indices) {
        const p = pipe[sIdx].parameters;
        for (let b = 0; b < 15; b++) {
          if (!p[`e${b}`]) continue;
          const t = (p[`t${b}`] || "pk").toLowerCase();
          const f = Math.max(1, Math.min(24000, Number(p[`f${b}`]) || 1000));
          const g = Number(p[`g${b}`]) || 0;
          const q = Math.max(0.05, Math.min(40, Number(p[`q${b}`]) || 1.0));
          if (NON_GAIN.has(t)) nonGainBands.push({ t, f, g: 0, q });
          else if (Math.abs(g) >= 0.05) gainBands.push({ t: t === "ls" || t === "hs" ? t : "pk", f, g, q });
        }
      }
      return { gainBands, nonGainBands };
    };
    const ee = encJson(enabledStereo);
    const rustCollect = callJson(xa.corrections_collect_json, [ep2.p, ep2.len, ee.p, ee.len]).value;
    check("corrections collect", deepEqC(rustCollect, jsCollect(enabledStereo)), `rust=${canon(rustCollect).slice(0, 200)}`);

    // Transcribed write plan rounding (js/main-corrections.js:437-475).
    const jsWritePlan = (sortedBands) => {
      const neededBlocks = Math.max(1, Math.ceil(sortedBands.length / 15));
      const blocks = [];
      for (let blk = 0; blk < neededBlocks; blk++) {
        const slots = [];
        for (let b = 0; b < 15; b++) {
          const flatIdx = blk * 15 + b;
          if (flatIdx < sortedBands.length) {
            const band = sortedBands[flatIdx];
            slots.push({
              e: true, t: band.t,
              f: band.f < 100 ? Math.round(band.f * 2) / 2 : Math.round(band.f),
              g: NON_GAIN.has(band.t) ? 0 : Math.round(band.g * 100) / 100,
              q: Math.round(band.q * 1000) / 1000,
            });
          } else slots.push({ e: false, g: 0 });
        }
        blocks.push(slots);
      }
      return { neededBlocks, blocks };
    };
    const sorted = [
      { t: "pk", f: 63.3, g: -2.345, q: 1.2345 },
      { t: "lp", f: 12000.4, g: 7, q: 0.7071 },
      { t: "ls", f: 99.9, g: -0.004, q: 40 },
    ];
    const eb = encJson(sorted);
    const rustPlan = callJson(xa.corrections_write_plan_json, [eb.p, eb.len]).value;
    check("corrections write plan", deepEqC(rustPlan, jsWritePlan(sorted)), `rust=${canon(rustPlan).slice(0, 200)}`);
  }

  // ---- exporters (transcribed from js/export-handlers.js) ------------------
  {
    const jsExportPreset = (preset, timestamp) => {
      const exportObj = preset ? JSON.parse(JSON.stringify(preset)) : { name: "Exported preset", pipeline: [] };
      const wet = [];
      exportObj.pipeline.forEach((s) => {
        delete s._origParams;
        delete s._origIrParams;
        if (s.name === "IR Reverb" && s.parameters && typeof s.parameters.dw === "number") {
          if (s.parameters.dw > 12) s.parameters.dw = 0;
          else if (s.parameters.dw < -96) s.parameters.dw = -96;
          wet.push(`${s.parameters.dw >= 0 ? "+" : ""}${s.parameters.dw.toFixed(1)} dB`);
        }
      });
      exportObj.timestamp = timestamp;
      return {
        preset: exportObj,
        filename: `${(exportObj.name || "preset").replace(/[^a-z0-9_-]/gi, "_")}.effetune_preset`,
        wetLevels: wet,
      };
    };
    const presetIn = {
      name: "My Preset!",
      pipeline: [
        { name: "15Band PEQ", _origParams: { x: 1 }, parameters: { e0: true } },
        { name: "IR Reverb", _origIrParams: {}, parameters: { dw: 40 } },
        { name: "IR Reverb", parameters: { dw: -200 } },
        { name: "IR Reverb", parameters: { dw: -15.35 } },
      ],
    };
    const ep = encJson(presetIn);
    const rustExp = callJson(xa.preset_export_json, [ep.p, ep.len, 1700000000000]).value;
    const jsExp = jsExportPreset(presetIn, 1700000000000);
    check("exporters preset", deepEqC(rustExp, jsExp), `rust=${canon(rustExp).slice(0, 220)} js=${canon(jsExp).slice(0, 220)}`);

    const jsExportApo = (preset, overlay) => {
      const lines = [
        "# Exported from MyBRIR — compensated headphone response, BRIR and preset analysis",
        `Preamp: ${(overlay.preampDb || 0).toFixed(2)} dB`,
        "",
      ];
      let idx = 1;
      const typeMap = { pk: "PK", ls: "LSC", hs: "HSC", lp: "LPQ", hp: "HPQ", bp: "BP", no: "NO", ap: "AP" };
      if (preset?.pipeline) {
        let secOn = true;
        for (const s of preset.pipeline) {
          if (s.name === "Section") { secOn = s.enabled !== false; continue; }
          if (!s.enabled || !secOn) continue;
          if (s.name === "15Band PEQ" || s.name === "PEQ") {
            const ch = s.channel === "L" || s.channel === "R" ? s.channel : "ALL";
            lines.push(`Channel: ${ch}`);
            for (let b = 0; b < 15; b++) {
              if (!s.parameters?.[`e${b}`]) continue;
              const t = typeMap[(s.parameters[`t${b}`] || "pk").toLowerCase()] || "PK";
              const f = Number(s.parameters[`f${b}`]).toFixed(2);
              const g = Number(s.parameters[`g${b}`]).toFixed(2);
              const q = Number(s.parameters[`q${b}`]).toFixed(4);
              lines.push(`Filter ${idx++}: ON ${t} Fc ${f} Hz Gain ${g} dB Q ${q}`);
            }
            lines.push("");
          }
        }
      }
      if (overlay.enabled && overlay.filters.length > 0) {
        for (const f of overlay.filters) {
          lines.push(`Channel: ${f.channel === "L" || f.channel === "R" ? f.channel : "ALL"}`);
          const t = typeMap[f.type] || "PK";
          lines.push(`Filter ${idx++}: ${f.enabled ? "ON" : "OFF"} ${t} Fc ${f.f0} Hz Gain ${f.gainDb} dB Q ${f.q}`);
        }
      }
      return lines.join("\n");
    };
    const apoPreset = { pipeline: [
      { name: "Section", enabled: false, parameters: {} },
      { name: "15Band PEQ", enabled: true, parameters: { e0: true, t0: "pk", f0: 1000, g0: 6, q0: 1.41, e1: true, t1: "lp", f1: 18000, g1: 0, q1: 0.7071 } },
      { name: "Section", enabled: true, parameters: {} },
      { name: "PEQ", enabled: true, channel: "R", parameters: { e0: true, t0: "hs", f0: 9000.5, g0: -4.25, q0: 0.7 } },
    ] };
    const apoOverlay = { enabled: true, preampDb: -3.5, filters: [
      { enabled: true, type: "hs", f0: 10000, gainDb: -5, q: 0.7, channel: "L" },
      { enabled: false, type: "pk", f0: 2500, gainDb: 3, q: 1.2, channel: "BOTH" },
    ] };
    const epp = encJson(apoPreset), epo = encJson(apoOverlay);
    const rustApo = callText(xa.apo_export_text, [epp.p, epp.len, epo.p, epo.len]).text;
    const jsApo = jsExportApo(apoPreset, apoOverlay);
    check("exporters apo text (exact)", rustApo === jsApo,
      rustApo === jsApo ? "" : `rust=${JSON.stringify(rustApo)} js=${JSON.stringify(jsApo)}`);

    const n = 5;
    const freqs = [20, 100, 1000, 10000, 20000];
    const mk = (base) => freqs.map((_, i) => base + i * 0.12345);
    const curves = [mk(0), mk(1), mk(2), mk(3), mk(4), mk(5), mk(-1)];
    const jsCsv = (() => {
      const rows = ["Frequency_Hz,Base_L_dB,Base_R_dB,Net_DSP_L_dB,Net_DSP_R_dB,Final_L_dB,Final_R_dB,Speaker_Target_dB"];
      for (let i = 0; i < n; i++) rows.push([freqs[i].toFixed(3), ...curves.map((c) => c[i].toFixed(4))].join(","));
      return rows.join("\n");
    })();
    const ptrs = [freqs, ...curves].map((a) => aAlloc(new Uint8Array(new Float64Array(a).buffer)));
    const rustCsv = callText(xa.csv_export_text, [...ptrs, n]).text;
    check("exporters csv (exact)", rustCsv === jsCsv, rustCsv === jsCsv ? "" : `rust=${JSON.stringify(rustCsv)} js=${JSON.stringify(jsCsv)}`);
  }

  // ---- undo (diff label transcribed; poll/coalesce/persist/trim transcribed) --
  {
    // Transcribed js/undo-redo.js:103-115 (chRef identity via _chRef tag).
    const jsDiffLabel = (prev, cur) => {
      if (prev._chRef !== cur._chRef || prev.b.brirFileName !== cur.b.brirFileName || prev.b.brirLoaded !== cur.b.brirLoaded) {
        return cur.b.brirLoaded ? "BRIR load / synthesis" : "BRIR unload";
      }
      const pj = prev.j, cj = cur.j;
      if (pj.presetFileName !== cj.presetFileName) return "preset load";
      if (JSON.stringify(pj.preset) !== JSON.stringify(cj.preset)) return "EQ / pipeline change";
      if (pj.iemLoaded !== cj.iemLoaded || pj.iemLabel !== cj.iemLabel) return "Headphone load";
      if (JSON.stringify(pj.apoOverlay) !== JSON.stringify(cj.apoOverlay)) return "APO overlay change";
      if (JSON.stringify(pj.upmix71) !== JSON.stringify(cj.upmix71)) return "Virtual 7.1 change";
      if (JSON.stringify(pj.spatial) !== JSON.stringify(cj.spatial)) return "Spatial player change";
      if (JSON.stringify(pj.iemPointsL) !== JSON.stringify(cj.iemPointsL) || JSON.stringify(pj.iemPointsR) !== JSON.stringify(cj.iemPointsR)) return "Headphone change";
      return "settings change";
    };
    const snap = (j, b, chRef = null) => ({ j, b, _chRef: chRef });
    const baseJ = { presetFileName: "a.json", preset: { x: 1 }, iemLoaded: false, iemLabel: "n", apoOverlay: {}, upmix71: {}, iemPointsL: [], iemPointsR: [] };
    const baseB = { brirFileName: "b.wav", brirLoaded: false };
    const cases = [
      ["brir load", snap(baseJ, baseB), snap(baseJ, { brirFileName: "b.wav", brirLoaded: true })],
      ["brir unload", snap(baseJ, { brirFileName: "b.wav", brirLoaded: true }), snap(baseJ, baseB)],
      ["chref identity", snap(baseJ, baseB, 1), snap(baseJ, baseB, 2)],
      ["preset load", snap(baseJ, baseB), snap({ ...baseJ, presetFileName: "c.json" }, baseB)],
      ["eq change", snap(baseJ, baseB), snap({ ...baseJ, preset: { x: 2 } }, baseB)],
      ["headphone load", snap(baseJ, baseB), snap({ ...baseJ, iemLabel: "other" }, baseB)],
      ["apo change", snap(baseJ, baseB), snap({ ...baseJ, apoOverlay: { enabled: true } }, baseB)],
      ["upmix change", snap(baseJ, baseB), snap({ ...baseJ, upmix71: { enabled: true } }, baseB)],
      ["spatial change", snap(baseJ, baseB), snap({ ...baseJ, spatial: { volumeDb: -3 } }, baseB)],
      ["iem points", snap(baseJ, baseB), snap({ ...baseJ, iemPointsR: [{ f: 20, db: 0 }] }, baseB)],
      ["settings", snap(baseJ, baseB), snap(baseJ, baseB)],
    ];
    let diffOk = true;
    for (const [name, prev, cur] of cases) {
      const ep = encJson(prev), ec = encJson(cur);
      const rust = callText(xa.undo_diff_label_json, [ep.p, ep.len, ec.p, ec.len]).text;
      const want = jsDiffLabel(prev, cur);
      if (rust !== want) { diffOk = false; console.log(`  diff ${name}: rust=${rust} js=${want}`); }
    }
    check("undo diff labels", diffOk);

    // Poll gating sequence (tick increments only on the active path).
    const pollCases = [
      // [applying, suppress, hasLast, hidden, version, seen]
      [0, 0, 1, 0, 1, 1], [0, 0, 1, 0, 1, 1], [0, 0, 1, 0, 1, 1], [0, 0, 1, 0, 1, 1], [0, 0, 1, 0, 1, 1],
      [1, 0, 1, 0, 2, 1], [0, 0, 1, 1, 2, 1], [0, 0, 0, 0, 2, 1], [0, 0, 1, 0, 2, 1],
    ];
    let pollOk = true, tick = 0;
    for (const [a, s, h, hid, v, seen] of pollCases) {
      let want;
      if (a || s || !h || hid) want = 0;
      else { tick++; want = (v === seen && tick % 5 !== 0) ? 1 : 2; }
      const got = xa.undo_poll_decision(a, s, h, hid, v, seen, tick);
      if (got !== want) { pollOk = false; console.log(`  poll tick=${tick}: rust=${got} js=${want}`); }
    }
    check("undo poll gating", pollOk);

    const pushCases = [
      ["EQ / pipeline change", "EQ / pipeline change", 1000, 900, false],
      ["EQ / pipeline change", "EQ / pipeline change", 3000, 900, true],
      ["other", "EQ / pipeline change", 1000, 900, true],
      [null, "x", 0, 0, true],
    ];
    let pushOk = true;
    for (const [top, label, now, last, want] of pushCases) {
      const et = top === null ? { p: 0, len: 0 } : enc(top);
      const el = enc(label);
      const got = xa.undo_should_push(et.p, et.len, el.p, el.len, now, last) === 1;
      if (got !== want) { pushOk = false; console.log(`  push ${top}/${label} @${now}: rust=${got} js=${want}`); }
    }
    check("undo coalesce", pushOk);

    // Serialize plan (transcribed js/undo-redo.js:471-489).
    const jsSerializeSeq = (snaps, timestamp) => {
      const store = new Map();
      let seq = 0;
      return snaps.map((snap) => {
        let brirBlobId = null, chLens = null;
        if (snap._chRefId) {
          let rec = store.get(snap._chRefId);
          if (!rec) {
            rec = { id: `b${timestamp}_${seq++}`, bytes: snap._chLens.reduce((a, c) => a + c, 0) * 4 };
            store.set(snap._chRefId, rec);
          }
          brirBlobId = rec.id;
          chLens = snap._chLens;
        }
        return { snap: { j: snap.j, b: snap.b, brirBlobId, chLens }, blobId: store.get(snap._chRefId)?.id === brirBlobId && snap._chRefId ? brirBlobId : null };
      });
    };
    const serSnaps = [
      { j: { x: 1 }, b: {}, _chRefId: "ch-a", _chLens: [100, 50] },
      { j: { x: 2 }, b: {}, _chRefId: "ch-a", _chLens: [100, 50] },
      { j: { x: 3 }, b: {} },
      { j: { x: 4 }, b: {}, _chRefId: "ch-b", _chLens: [10] },
    ];
    const jsSer = jsSerializeSeq(serSnaps, 999);
    let serOk = true;
    serSnaps.forEach((snap, i) => {
      const e = encJson(snap);
      const rust = callJson(xa.undo_serialize_snap_json, [e.p, e.len, 999, 0]).value;
      // Rust is stateless per call (JS Map persists): ids for snap2 differ
      // by design; compare shape + first-blob id + bytes accounting.
      if (i === 0 && !(rust.snap.brirBlobId === "b999_0" && rust.blobBytes === 600)) serOk = false;
      if (i === 2 && rust.snap.brirBlobId !== null) serOk = false;
      if (i === 3 && rust.blobBytes !== 40) serOk = false;
      if (canon(rust.snap.j) !== canon(jsSer[i].snap.j)) serOk = false;
    });
    check("undo serialize snap plan", serOk);

    // Persist eviction (transcribed :494-508) at reduced scale via sizes.
    const jsEvict = (undoIds, redoIds, sizes, currentId) => {
      const total = (u, r) => {
        const used = new Set();
        u.forEach((x) => x && used.add(x)); r.forEach((x) => x && used.add(x));
        if (currentId) used.add(currentId);
        return [...used].reduce((a, id) => a + (sizes[id] || 0), 0);
      };
      let du = 0, dr = 0;
      const MAXB = 64 * 1024 * 1024;
      while (total(undoIds.slice(du), redoIds.slice(dr)) > MAXB && undoIds.length - du > 1) du++;
      while (total(undoIds.slice(du), redoIds.slice(dr)) > MAXB && redoIds.length - dr > 1) dr++;
      return { dropUndo: du, dropRedo: dr };
    };
    const evCases = [
      [["b1", "b2"], ["b1"], { b1: 40 * 1048576, b2: 40 * 1048576 }, null],
      [["b1", "b2", "b3"], ["b4", "b5"], { b1: 30000000, b2: 30000000, b3: 30000000, b4: 30000000, b5: 10 }, "b5"],
      [["b1"], [], { b1: 100 }, null],
    ];
    let evOk = true;
    for (const [u, r, sizes, cur] of evCases) {
      const ei = encJson({ undoIds: u, redoIds: r, sizes, currentId: cur });
      const rust = callJson(xa.undo_persist_eviction_json, [ei.p, ei.len]).value;
      const want = jsEvict(u, r, sizes, cur);
      if (!deepEqC(rust, want)) { evOk = false; console.log(`  evict rust=${JSON.stringify(rust)} js=${JSON.stringify(want)}`); }
    }
    check("undo persist eviction", evOk);

    // Trim plan (transcribed :548-560).
    const jsTrim = (undo, redo) => {
      let used = 0;
      const visit = (stack) => {
        const keep = stack.map(() => true);
        for (let i = stack.length - 1; i >= 0; i--) {
          const [bytes, hasBlob, hasChRef] = stack[i];
          if (!hasChRef) continue;
          if (used + bytes <= 8 * 1024 * 1024) used += bytes;
          else if (hasBlob) keep[i] = false;
        }
        return keep;
      };
      return { undoKeep: visit(undo), redoKeep: visit(redo) };
    };
    const trimIn = {
      undo: [[4 * 1048576, true, true], [6 * 1048576, true, true], [1048576, false, true], [0, false, false]],
      redo: [[2 * 1048576, true, true], [9 * 1048576, true, true], [1048576, false, true]],
    };
    const et = encJson({ undo: trimIn.undo.map(([b, h]) => [b, h]), redo: trimIn.redo.map(([b, h]) => [b, h]) });
    const rustTrim = callJson(xa.undo_trim_plan_json, [et.p, et.len]).value;
    check("undo trim plan", deepEqC(rustTrim, jsTrim(trimIn.undo, trimIn.redo)),
      `rust=${JSON.stringify(rustTrim)} js=${JSON.stringify(jsTrim(trimIn.undo, trimIn.redo))}`);
  }
}

// ===========================================================================
// Part 3: R3 live-routing decisions (app-core live module) vs the real
// js/live-routing.js functions loaded into a stubbed vm context, plus
// 1:1 transcriptions of the inline decision blocks (probeFlow tree,
// recoveryStillNeeded, settle wait, meter gap, ctx prefs, gum
// constraints, auto-start gate).
// ===========================================================================
{
  const appBytes3 = fs.readFileSync(path.join(ROOT, "vendor", "app-core", "app-core.wasm"));
  const { instance: appInst3 } = await WebAssembly.instantiate(appBytes3, {});
  const xa3 = appInst3.exports;
  const aAlloc3 = (bytes) => {
    const p = xa3.alloc_bytes(Math.max(8, bytes.length));
    new Uint8Array(xa3.memory.buffer, p, bytes.length).set(bytes);
    return p;
  };
  const enc3 = (s) => { const b = new TextEncoder().encode(s); return { p: aAlloc3(b), len: b.length }; };
  const encJson3 = (v) => enc3(JSON.stringify(v));
  const canon3 = (v) => {
    if (Array.isArray(v)) return `[${v.map(canon3).join(",")}]`;
    if (v && typeof v === "object") return `{${Object.keys(v).sort().map((k) => `${JSON.stringify(k)}:${canon3(v[k])}`).join(",")}}`;
    return JSON.stringify(v);
  };

  const lsStore = {};
  const timeouts = [];
  let timerSeq = 0;
  const elStub3 = () => ({
    classList: { toggle() {}, add() {}, remove() {}, contains: () => false },
    style: {}, dataset: {}, textContent: "", innerHTML: "", value: "", checked: false, disabled: false,
    addEventListener() {}, appendChild() {}, remove() {}, click() {},
    querySelector: () => null, querySelectorAll: () => [], selectedOptions: [],
  });
  const L = {
    console, URL, Blob, File, Event, structuredClone, performance,
    setTimeout: (cb, ms) => { timeouts.push(ms); return ++timerSeq; },
    clearTimeout() {}, setInterval: () => 1, clearInterval() {},
    addEventListener() {}, removeEventListener() {},
    document: {
      getElementById: () => elStub3(), createElement: () => elStub3(), addEventListener() {},
      querySelectorAll: () => [], body: elStub3(), documentElement: { getAttribute: () => "dark" },
      hidden: false, visibilityState: "visible",
    },
    localStorage: {
      getItem: (k) => (k in lsStore ? lsStore[k] : null),
      setItem: (k, v) => { lsStore[k] = String(v); },
      removeItem: (k) => { delete lsStore[k]; },
    },
    navigator: {
      mediaDevices: {
        addEventListener() {},
        enumerateDevices: async () => [],
        getUserMedia: async () => { throw new Error("stub"); },
      },
    },
    location: { href: "http://localhost/" },
    audioEngine: {
      ctx: null, engineInfo: null, activeBranch: null, activePatch: null, rebuildSeq: 0,
      muted: false, outputGainDb: 0, dspActive: true, limiterEnabled: false,
    },
    audioEl: { paused: true, ended: false, addEventListener() {} },
    showToast() {}, syncSlotCardVisuals() {}, renderCanvas() {}, scheduleAudioDspUpdate() {},
  };
  L.window = L;
  L.globalThis = L;
  L.self = L;
  vm.createContext(L);
  // Served-path stubs: the JS mirrors in live-routing.js were deleted
  // (R7 finale); the vm functions now call the real app-core exports
  // through the same staging the pool wrappers use, so these checks
  // gate the wiring (kind args, prefs passthrough, list indexing)
  // against the Rust values computed directly below.
  L.appLiveSavedIdentity = (prefs, kind) => {
    const e = encJson3(prefs || {});
    const op = xa3.alloc_bytes(4096);
    const need = xa3.live_saved_identity_json(e.p, e.len, kind, op, 4096);
    if (!(need > 0)) return null;
    return JSON.parse(new TextDecoder().decode(new Uint8Array(xa3.memory.buffer, op, 4096)).replace(/\0.*$/s, ""));
  };
  L.appMatchLiveDevice = (devices, kind, saved) => {
    const ed = encJson3(devices || []), ek = enc3(kind), es = encJson3(saved || {});
    const rc = xa3.live_match_device(ed.p, ed.len, ek.p, ek.len, es.p, es.len);
    return rc === -2 ? null : rc;
  };
  L.appLiveRestartDelay = (attempt) => xa3.live_restart_delay_ms(attempt);
  L.appEffectiveMeterFps = (raw, ps, charging) => {
    const e = enc3(raw == null ? "" : String(raw));
    return xa3.live_effective_meter_fps(e.p, e.len, ps ? 1 : 0, charging == null ? -1 : (charging ? 1 : 0));
  };
  try {
    vm.runInContext(fs.readFileSync(path.join(ROOT, "tests", "reference", "targets-and-state.js"), "utf8"), L, { filename: "js/targets-and-state.js" });
  } catch (e) {
    console.log(`  (load targets-and-state.js: ${e.message?.slice(0, 120)} — continuing)`);
  }
  try {
    vm.runInContext(fs.readFileSync(path.join(ROOT, "tests", "reference", "live-routing.js"), "utf8"), L, { filename: "js/live-routing.js" });
  } catch (e) {
    console.log(`  (load live-routing.js: ${e.message?.slice(0, 120)} — continuing)`);
  }
  const jfn3 = (name) => vm.runInContext(name, L);
  const jstate3 = jfn3("liveRoutingState");
  const setPrefs = (obj) => {
    lsStore["pubic.live.v1"] = JSON.stringify(obj);
    vm.runInContext("livePrefsCache = null", L);
  };
  const deepEq3 = (a, b) => canon3(a) === canon3(b);

  // ---- saved identities ----------------------------------------------------
  {
    const getIn = jfn3("getSavedInputIdentity");
    const getOut = jfn3("getSavedOutputIdentity");
    const cases = [
      ["input modern", 0, { inputDevice: { deviceId: "d1", label: "BlackHole", groupId: "g" } }],
      ["input legacy", 0, { inputDeviceId: "d2", inputLabel: "Mic" }],
      ["input empty modern falls through", 0, { inputDevice: { label: "" }, inputLabel: "Legacy" }],
      ["input none", 0, {}],
      ["output modern", 1, { outputDevice: { deviceId: "o1", label: "DAC", groupId: "g2" } }],
      ["output legacy", 1, { outputLabel: "Headphones" }],
      ["output none", 1, {}],
    ];
    let ok = true;
    for (const [name, kind, prefs] of cases) {
      setPrefs(prefs);
      const jsVal = kind === 0 ? getIn() : getOut();
      const e = encJson3(prefs);
      const op = xa3.alloc_bytes(4096);
      xa3.live_saved_identity_json(e.p, e.len, kind, op, 4096);
      const rustVal = JSON.parse(new TextDecoder().decode(new Uint8Array(xa3.memory.buffer, op, 4096).slice()).replace(/\0.*$/s, ""));
      const jsNorm = jsVal === undefined ? null : jsVal;
      if (!deepEq3(rustVal, jsNorm)) { ok = false; console.log(`  identity ${name}: rust=${JSON.stringify(rustVal)} js=${JSON.stringify(jsNorm)}`); }
    }
    check("live saved identities", ok);
  }

  // ---- device matching -------------------------------------------------------
  {
    const matchJs = jfn3("matchLiveDevice");
    const devices = [
      { kind: "audioinput", label: "Mic", deviceId: "a", groupId: "g1" },
      { kind: "audioinput", label: "Mic", deviceId: "b", groupId: "g2" },
      { kind: "audiooutput", label: "Mic", deviceId: "c", groupId: "g1" },
      { kind: "audioinput", label: "Other", deviceId: "d", groupId: "g1" },
    ];
    const cases = [
      ["by label+group", "audioinput", { label: "Mic", groupId: "g2", deviceId: "a" }],
      ["by deviceId", "audioinput", { label: "Nope", groupId: "", deviceId: "d" }],
      ["by label", "audioinput", { label: "Mic", groupId: "", deviceId: "" }],
      ["output kind", "audiooutput", { label: "Mic", groupId: "g1", deviceId: "" }],
      ["no match", "audioinput", { label: "X", groupId: "", deviceId: "zzz" }],
      ["null saved", "audioinput", null],
    ];
    let ok = true;
    for (const [name, kind, saved] of cases) {
      const jsVal = matchJs(devices, kind, saved);
      const ed = encJson3(devices), ek = enc3(kind), es = encJson3(saved);
      const rc = xa3.live_match_device(ed.p, ed.len, ek.p, ek.len, es.p, es.len);
      const filtered = devices.filter((d) => d.kind === kind);
      const rustVal = rc >= 0 ? filtered[rc] : null;
      const pass = (jsVal === null && (rustVal === null)) || (jsVal && rustVal && jsVal.deviceId === rustVal.deviceId);
      if (!pass) { ok = false; console.log(`  match ${name}: rustRc=${rc} js=${JSON.stringify(jsVal)}`); }
    }
    check("live device matching", ok);
  }

  // ---- restart backoff ---------------------------------------------------------
  {
    const sched = jfn3("scheduleLiveRestart");
    vm.runInContext("liveRoutingState.wantActive = true; liveRoutingState.active = false; liveRoutingState.busy = false; liveRoutingState.restartTimer = null; liveRoutingState.restartAttempt = 0;", L);
    let ok = true;
    for (let attempt = 1; attempt <= 8; attempt++) {
      timeouts.length = 0;
      sched();
      const jsDelay = timeouts[timeouts.length - 1];
      const rustDelay = xa3.live_restart_delay_ms(attempt);
      if (jsDelay !== rustDelay) { ok = false; console.log(`  backoff attempt ${attempt}: rust=${rustDelay} js=${jsDelay}`); }
      vm.runInContext("liveRoutingState.restartTimer = null;", L);
    }
    check("live restart backoff", ok);
  }

  // ---- meter fps -----------------------------------------------------------------
  {
    const fpsJs = jfn3("effectiveLiveMeterFps");
    const cases = [
      [{ meterFps: 60 }, null, 60],
      [{ meterFps: "30", powerSaver: true }, false, 5],
      [{ meterFps: 60, powerSaver: true }, true, 60],
      [{ meterFps: "junk" }, null, 10],
      [{}, null, 10],
      [{ meterFps: 20 }, null, 20],
      [{ meterFps: 5, powerSaver: true }, false, 5],
      [{ meterFps: 10, powerSaver: true }, false, 5],
      [{ powerSaver: true }, false, 5],
      [{ meterFps: "30abc" }, null, 30],
    ];
    let ok = true;
    for (const [prefs, charging, want] of cases) {
      setPrefs(prefs);
      vm.runInContext(charging === null ? "liveRoutingState.battery = null;" : `liveRoutingState.battery = { charging: ${charging} };`, L);
      const jsVal = fpsJs();
      const e = enc3(prefs.meterFps == null ? "" : String(prefs.meterFps));
      const rustVal = xa3.live_effective_meter_fps(e.p, e.len, prefs.powerSaver ? 1 : 0, charging === null ? -1 : charging ? 1 : 0);
      if (jsVal !== want || rustVal !== want) { ok = false; console.log(`  fps ${JSON.stringify(prefs)}/${charging}: rust=${rustVal} js=${jsVal} want=${want}`); }
    }
    check("live effective meter fps", ok);
  }

  // ---- probe classification (transcribed JS tree) --------------------------------
  {
    const jsProbeOk = (s, s2, waitMs, shouldFlow) => {
      const minDt = Math.max(0.03, (waitMs / 1000) * 0.5);
      const windowOk = (x) => !!x && x.state === "running" && x.dt > minDt && (x.cdt == null || x.cdt > minDt * 0.5);
      let ok;
      if (!shouldFlow) ok = s.state === "running" || s.state === "suspended";
      else if (windowOk(s)) ok = true;
      else if (s.state === "running" && s.dt > 0.03) ok = windowOk(s2);
      else ok = false;
      return ok;
    };
    const codeOf = (state) => (state === "running" ? 0 : state === "suspended" ? 1 : state === "interrupted" ? 2 : state === "closed" ? 3 : 4);
    const rustProbeOk = (s, s2, waitMs, shouldFlow) => {
      const c1 = xa3.live_probe_classify(codeOf(s.state), s.dt, s.cdt == null ? NaN : s.cdt, s.cdt == null ? 0 : 1, waitMs, shouldFlow ? 1 : 0);
      if (c1 === 1 || c1 === 3) return true;
      if (c1 === 2) {
        if (!s2) return false;
        return xa3.live_probe_classify(codeOf(s2.state), s2.dt, s2.cdt == null ? NaN : s2.cdt, s2.cdt == null ? 0 : 1, waitMs, 1) === 1;
      }
      return false;
    };
    const R = (state, dt, cdt = null) => ({ state, dt, cdt });
    const cases = [
      [R("running", 0.29, 0.28), null, 300, true],
      [R("running", 0.061, 0.06), R("running", 0.29, 0.29), 300, true],
      [R("running", 0.061, 0.06), R("running", 0.05, 0.05), 300, true],
      [R("running", 0.01, null), null, 300, true],
      [R("suspended", 0, null), null, 300, true],
      [R("suspended", 0, null), null, 300, false],
      [R("running", 0, null), null, 250, false],
      [R("closed", 0, null), null, 300, false],
      [R("running", 0.2, 0.01), R("running", 0.2, 0.19), 300, true],
      [R("interrupted", 0.3, 0.3), null, 300, false],
    ];
    let ok = true;
    cases.forEach(([s, s2, waitMs, sf], i) => {
      const want = jsProbeOk(s, s2, waitMs, sf);
      const got = rustProbeOk(s, s2, waitMs, sf);
      if (got !== want) { ok = false; console.log(`  probe case${i}: rust=${got} js=${want} s=${JSON.stringify(s)} sf=${sf}`); }
    });
    check("live probe classification", ok);
  }

  // ---- recovery-needed / settle / meter gap (transcribed) --------------------------
  {
    const jsRecovery = ({ ctxClosed, shouldFlow, state, autoSuspended, targetId, curSink, rebind, probeOk }) => {
      if (ctxClosed) return false;
      if (shouldFlow && state !== "running" && !autoSuspended) return true;
      if (targetId && (curSink || "") !== targetId) return true;
      if (rebind) return !probeOk;
      return false;
    };
    const codeOf = (state) => (state === "running" ? 0 : state === "suspended" || state === "interrupted" ? 1 : 2);
    const cases = [
      { ctxClosed: true, shouldFlow: true, state: "closed", autoSuspended: false, targetId: "x", curSink: "", rebind: true, probeOk: false },
      { shouldFlow: true, state: "suspended", autoSuspended: false, targetId: "", curSink: "", rebind: false, probeOk: false },
      { shouldFlow: true, state: "suspended", autoSuspended: true, targetId: "", curSink: "", rebind: false, probeOk: false },
      { shouldFlow: false, state: "running", autoSuspended: false, targetId: "dac", curSink: "", rebind: false, probeOk: false },
      { shouldFlow: false, state: "running", autoSuspended: false, targetId: "dac", curSink: "dac", rebind: true, probeOk: true },
      { shouldFlow: false, state: "running", autoSuspended: false, targetId: "", curSink: "dac", rebind: true, probeOk: false },
      { shouldFlow: false, state: "running", autoSuspended: false, targetId: "", curSink: "", rebind: false, probeOk: false },
    ];
    let ok = true;
    for (const c of cases) {
      const want = jsRecovery(c);
      const got = xa3.live_recovery_needed(
        c.shouldFlow ? 1 : 0, c.ctxClosed ? 2 : codeOf(c.state), c.autoSuspended ? 1 : 0,
        c.targetId ? 1 : 0, (c.curSink || "") !== (c.targetId || "") ? 1 : 0, c.rebind ? 1 : 0, c.probeOk ? 1 : 0) === 1;
      if (got !== want) { ok = false; console.log(`  recovery ${JSON.stringify(c)}: rust=${got} js=${want}`); }
    }
    check("live recovery-needed decision", ok);

    const jsSettle = (appearedTs, now) => Math.min(2000, Math.max(0, 1200 - (now - appearedTs)));
    check("live settle wait", [[1000, 1000], [1000, 1600], [1000, 99999], [5000, 4000]].every(
      ([a, n]) => xa3.live_settle_wait_ms(a, n) === jsSettle(a, n)));

    const jsGap = (fps, hidden, silentLong) => {
      const meterGap = fps ? 1000 / fps : 100;
      return hidden ? Math.max(meterGap, 500) : silentLong ? Math.max(meterGap, 100) : meterGap;
    };
    check("live meter gap tiers", [[30, false, false], [0, false, false], [60, true, false], [10, false, true], [60, false, true]].every(
      ([fps, h, s]) => xa3.live_meter_gap_ms(fps, h ? 1 : 0, s ? 1 : 0) === jsGap(fps, h, s)));
  }

  // ---- ctx prefs (transcribed readLiveCtxPrefs) -------------------------------------
  {
    const jsCtxPrefs = (raw) => {
      const dflt = { sampleRate: 48000, latencyHint: "interactive" };
      try {
        if (!raw) return dflt;
        const controls = JSON.parse(raw)?.controls || {};
        const sr = parseInt(controls.liveCtxSampleRateSelect?.v, 10);
        const lh = String(controls.liveLatencyHintSelect?.v || "");
        return {
          sampleRate: [44100, 48000, 96000].includes(sr) ? sr : dflt.sampleRate,
          latencyHint: ["interactive", "playback", "balanced", "default"].includes(lh) ? lh : dflt.latencyHint,
        };
      } catch (_) { return dflt; }
    };
    const HINTS = ["interactive", "playback", "balanced", "default"];
    const cases = [
      null,
      JSON.stringify({ controls: { liveCtxSampleRateSelect: { v: "96000" }, liveLatencyHintSelect: { v: "playback" } } }),
      JSON.stringify({ controls: { liveCtxSampleRateSelect: { v: 44100 }, liveLatencyHintSelect: { v: "bogus" } } }),
      JSON.stringify({ controls: { liveCtxSampleRateSelect: { v: "12345" } } }),
      JSON.stringify({}),
      "not json",
    ];
    let ok = true;
    for (const raw of cases) {
      const want = jsCtxPrefs(raw);
      const e = enc3(raw || "");
      const op = xa3.alloc_bytes(8);
      xa3.live_ctx_prefs(e.p, e.len, op);
      const o = new Int32Array(xa3.memory.buffer, op, 2);
      const got = { sampleRate: o[0], latencyHint: HINTS[o[1]] };
      if (!deepEq3(got, want)) { ok = false; console.log(`  ctxprefs raw=${raw}: rust=${JSON.stringify(got)} js=${JSON.stringify(want)}`); }
    }
    check("live ctx prefs", ok);
  }

  // ---- gum constraints / auto-start / wake lock (transcribed) -------------------------
  {
    const jsGum = (deviceId, sampleRate) => ({
      deviceId: deviceId ? { exact: deviceId } : undefined,
      echoCancellation: false, noiseSuppression: false, autoGainControl: false,
      channelCount: 2, sampleRate: { ideal: sampleRate },
    });
    let ok = true;
    for (const [dev, sr] of [["dac-1", 48000], ["", 44100]]) {
      const e = enc3(dev);
      const op = xa3.alloc_bytes(4096);
      const need = xa3.live_gum_constraints_json(e.p, e.len, dev ? 1 : 0, sr, 0, 0);
      xa3.live_gum_constraints_json(e.p, e.len, dev ? 1 : 0, sr, op, need);
      const rust = JSON.parse(new TextDecoder().decode(new Uint8Array(xa3.memory.buffer, op, need)));
      if (rust.deviceId === null) delete rust.deviceId;
      const want = JSON.parse(JSON.stringify(jsGum(dev, sr)));
      if (!deepEq3(rust, want)) { ok = false; console.log(`  gum dev=${dev}: rust=${JSON.stringify(rust)} js=${JSON.stringify(want)}`); }
    }
    check("live gum constraints", ok);

    const jsAutoStart = (wasActive, savedTab, uiTab) => {
      if (!wasActive) return false;
      if (savedTab === "mushra" || uiTab === "mushra") return false;
      return true;
    };
    const autoOk = [[true, "", "live"], [true, "mushra", "live"], [true, "", "mushra"], [false, "", "live"]]
      .every(([w, s, u]) => (xa3.live_auto_start(w ? 1 : 0, s === "mushra" ? 1 : 0, u === "mushra" ? 1 : 0) === 1) === jsAutoStart(w, s, u));
    check("live auto-start gate", autoOk);

    const wakeOk = [[true, true], [true, false], [false, true], [false, false]]
      .every(([p, a]) => (xa3.live_wake_lock_want(p ? 1 : 0, a ? 1 : 0) === 1) === Boolean(p && a));
    check("live wake-lock want", wakeOk);

    check("live SAB/MSTP capability flags present",
      typeof jstate3.sabAvailable === "boolean" && typeof jstate3.mstpAvailable === "boolean",
      `sab=${jstate3.sabAvailable} mstp=${jstate3.mstpAvailable}`);
  }
}

// ===========================================================================
// Part 4: R4 graph geometry (app-core graph module) vs transcribed
// js/graph-rendering.js formulas (pad {28,20,36,54}, plot clamp 50).
// ===========================================================================
{
  const appBytes4 = fs.readFileSync(path.join(ROOT, "vendor", "app-core", "app-core.wasm"));
  const { instance: appInst4 } = await WebAssembly.instantiate(appBytes4, {});
  const xa4 = appInst4.exports;
  const pad = { top: 28, right: 20, bottom: 36, left: 54 };
  const jsFreqAt = (i, n) => 20.0 * Math.pow(1000.0, i / (n - 1));
  const jsXOfF = (f, fMin, fMax, width) =>
    pad.left + ((Math.log10(f) - Math.log10(fMin)) / (Math.log10(fMax) - Math.log10(fMin))) * Math.max(50, width - pad.left - pad.right);
  const jsYOfDb = (db, yMin, yMax, height) =>
    pad.top + ((yMax - db) / (yMax - yMin)) * Math.max(50, height - pad.top - pad.bottom);
  const tol = 1e-9;
  let ok = true;
  for (const [i, n] of [[0, 1024], [1, 1024], [511, 1024], [1023, 1024], [5, 16]]) {
    const got = xa4.graph_freq_at(i, n);
    if (Math.abs(got - jsFreqAt(i, n)) > tol * Math.max(1, jsFreqAt(i, n))) { ok = false; console.log(`  freqAt ${i}/${n}: rust=${got} js=${jsFreqAt(i, n)}`); }
  }
  if (!Number.isNaN(xa4.graph_freq_at(0, 1)) || !Number.isNaN(jsFreqAt(0, 1))) { ok = false; console.log("  freqAt n=1 NaN mismatch"); }
  check("graph freq grid", ok);

  ok = true;
  const xCases = [[20, 20, 20000, 900], [1000, 20, 20000, 900], [20000, 20, 20000, 900], [100, 50, 5000, 320], [440, 20, 20000, 60]];
  for (const [f, fmin, fmax, w] of xCases) {
    const got = xa4.graph_x_of_f(f, fmin, fmax, w);
    const want = jsXOfF(f, fmin, fmax, w);
    if (Math.abs(got - want) > 1e-9) { ok = false; console.log(`  xOfF f=${f} w=${w}: rust=${got} js=${want}`); }
  }
  check("graph xOfF", ok);

  ok = true;
  const yCases = [[15, -15, 15, 420], [-15, -15, 15, 420], [0, -30, 30, 600], [3.5, -15, 15, 60]];
  for (const [db, ymin, ymax, h] of yCases) {
    const got = xa4.graph_y_of_db(db, ymin, ymax, h);
    const want = jsYOfDb(db, ymin, ymax, h);
    if (Math.abs(got - want) > 1e-9) { ok = false; console.log(`  yOfDb db=${db} h=${h}: rust=${got} js=${want}`); }
  }
  check("graph yOfDb", ok);

  {
    const n = 64;
    const target = Float64Array.from({ length: n }, (_, i) => Math.sin(i * 0.3) * 2);
    const tP = xa4.alloc_bytes(n * 8);
    new Float64Array(xa4.memory.buffer, tP, n).set(target);
    const oP = xa4.alloc_bytes(2 * n * 8);
    const rc = xa4.graph_bounds_band(tP, n, 2.5, -15, 15, 420, oP);
    const got = new Float64Array(xa4.memory.buffer, oP, 2 * n);
    let bandOk = rc === 1;
    for (let i = 0; i < n; i++) {
      if (Math.abs(got[i] - jsYOfDb(target[i] + 2.5, -15, 15, 420)) > 1e-9) bandOk = false;
      if (Math.abs(got[n + i] - jsYOfDb(target[i] - 2.5, -15, 15, 420)) > 1e-9) bandOk = false;
    }
    check("graph bounds band ±2.5dB", bandOk);
  }
}

// ===========================================================================
// Part 5 (R7): graph interaction math (app-core graph module) vs
// transcribed js/graph-interaction.js formulas (zoom buttons :96-109,
// drag pan :418-433, hit test :182-196, inverse axis mapping from
// graph-rendering.js xOfF/yOfDb definitions).
// ===========================================================================
{
  const appBytes5 = fs.readFileSync(path.join(ROOT, "vendor", "app-core", "app-core.wasm"));
  const { instance: appInst5 } = await WebAssembly.instantiate(appBytes5, {});
  const xa5 = appInst5.exports;
  const pad = { top: 28, right: 20, bottom: 36, left: 54 };
  const jsZoomIn = (yMin, yMax) => {
    const yMid = 0.5 * (yMin + yMax);
    const yHalf = Math.max(2, (yMax - yMin) * 0.38);
    return [yMid - yHalf, yMid + yHalf];
  };
  const jsZoomOut = (yMin, yMax) => {
    const yMid = 0.5 * (yMin + yMax);
    const yHalf = Math.min(60, (yMax - yMin) * 0.65);
    return [yMid - yHalf, yMid + yHalf];
  };
  const jsPan = (fMin0, fMax0, yMin0, yMax0, dx, dy, plotW, plotH) => {
    const logMin0 = Math.log10(fMin0), logMax0 = Math.log10(fMax0);
    const logSpan = logMax0 - logMin0;
    const dLog = -(dx / plotW) * logSpan;
    let nLogMin = logMin0 + dLog, nLogMax = logMax0 + dLog;
    if (nLogMin < Math.log10(20)) { nLogMin = Math.log10(20); nLogMax = nLogMin + logSpan; }
    if (nLogMax > Math.log10(20000)) { nLogMax = Math.log10(20000); nLogMin = nLogMax - logSpan; }
    const dDb = (dy / plotH) * (yMax0 - yMin0);
    return [Math.pow(10, nLogMin), Math.pow(10, nLogMax), yMin0 + dDb, yMax0 + dDb];
  };
  const jsXOfF = (f, fMin, fMax, width) =>
    pad.left + ((Math.log10(f) - Math.log10(fMin)) / (Math.log10(fMax) - Math.log10(fMin))) * Math.max(50, width - pad.left - pad.right);
  const jsNearest = (mx, my, pts) => {
    let best = null, bestDist = 13.0;
    pts.forEach(([x, y], i) => {
      const d = Math.hypot(mx - x, my - y);
      if (d < bestDist) { bestDist = d; best = i; }
    });
    return best === null ? -1 : best;
  };
  const closeArr = (a, b, tol = 1e-9) => a.every((x, i) => Math.abs(x - b[i]) <= tol * Math.max(1, Math.abs(b[i])));

  let ok = true;
  // WASM-side scratch buffers (alloc via app-core exports).
  const scratch2 = xa5.alloc_bytes(16);
  const scratch4 = xa5.alloc_bytes(32);
  const readF64 = (ptr, n) => [...new Float64Array(xa5.memory.buffer, ptr, n)];
  for (const [ymin, ymax] of [[-30, 30], [-2, 2], [-100, 100], [0, 4]]) {
    xa5.graph_zoom_y(ymin, ymax, 1, scratch2);
    if (!closeArr(readF64(scratch2, 2), jsZoomIn(ymin, ymax))) { ok = false; console.log(`  zoomIn ${ymin},${ymax}`); }
    xa5.graph_zoom_y(ymin, ymax, 0, scratch2);
    if (!closeArr(readF64(scratch2, 2), jsZoomOut(ymin, ymax))) { ok = false; console.log(`  zoomOut ${ymin},${ymax}`); }
  }
  check("graph zoom buttons", ok);

  ok = true;
  const panCases = [
    [20, 20000, -30, 30, 100, 20, 800, 356],
    [20, 20000, -30, 30, -400, -50, 800, 356],
    [100, 5000, -15, 15, 250, 89, 500, 200],
    [20, 2000, -30, 30, -9999, 0, 800, 356],
  ];
  for (const args of panCases) {
    xa5.graph_pan_view(...args, scratch4);
    const got = readF64(scratch4, 4);
    const want = jsPan(...args);
    if (!closeArr(got, want, 1e-9)) { ok = false; console.log(`  pan ${args}: rust=${got} js=${want}`); }
  }
  check("graph drag pan", ok);

  ok = true;
  for (const f of [20, 100, 1000, 7777, 20000]) {
    const x = jsXOfF(f, 20, 20000, 900);
    const back = xa5.graph_x_to_freq(x, 20, 20000, 900);
    if (Math.abs(back - f) > 1e-6 * f) { ok = false; console.log(`  xToFreq f=${f}: rust=${back}`); }
  }
  for (const db of [-15, 0, 3.5, 15]) {
    const y = pad.top + ((15 - db) / 30) * Math.max(50, 420 - pad.top - pad.bottom);
    const back = xa5.graph_y_to_db(y, -15, 15, 420);
    if (Math.abs(back - db) > 1e-9) { ok = false; console.log(`  yToDb db=${db}: rust=${back}`); }
  }
  check("graph inverse axis mapping", ok);

  ok = true;
  const pts = [[100, 100], [200, 200], [50, 300]];
  const ptsPtr = xa5.alloc_bytes(pts.length * 16);
  new Float64Array(xa5.memory.buffer, ptsPtr, pts.length * 2).set(pts.flat());
  for (const [mx, my] of [[100, 100], [112, 100], [113, 100], [0, 0], [205, 195]]) {
    const got = xa5.graph_nearest_handle(mx, my, ptsPtr, pts.length);
    const want = jsNearest(mx, my, pts);
    if (got !== want) { ok = false; console.log(`  nearest ${mx},${my}: rust=${got} js=${want}`); }
  }
  check("graph nearest handle (13px strict)", ok);
}

console.log(failures.length ? `\n${failures.length} FAIL` : "\nall r2-oracle gates passed");
process.exit(failures.length ? 1 : 0);
