/**
 * Main-thread side of the ASH worker pool (js/ash-worker.js).
 *
 * Workers keep their part of the grid and room resident between stages: grid
 * building is partitioned by elevation; DF calibration, export peak and
 * capture pairs by azimuth range. Each session owns its workers. Any failure
 * (no Worker support, script error, task exception) aborts the generation.
 */
const ASH_WORKER_SCRIPT_VERSION = (() => {
  try {
    const src = (document.currentScript && document.currentScript.src) || "";
    const m = src.match(/[?&]v=([^&]+)/);
    return m ? m[1] : "";
  } catch (_) {
    return "";
  }
})();

// Island boot stubs (ui-core is a deferred module; async boot paths in
// undo-redo/live-routing can race its registration on slow loads).
// Rust registration overwrites these; queued work flushes at init.
if (typeof window.renderPeqWorkbench !== "function") {
  window.__peqRenderQueued = true;
  window.renderPeqWorkbench = () => { window.__peqRenderQueued = true; };
}
if (typeof window.updateLiveLatencyReadout !== "function") {
  window.__liveLatencyDirty = true;
  window.updateLiveLatencyReadout = () => { window.__liveLatencyDirty = true; };
}
if (typeof window.renderCanvas !== "function") {
  window.__graphDirty = true;
  window.renderCanvas = () => { window.__graphDirty = true; };
}

const ashWorkerPool = { recs: null, nextId: 1 };
let ashPrewarmed = false;

// Main-thread ash-core instance for the synchronous analyzer path
// (js/calculation-engine.js octave smoothing; recalculateAll is synchronous app-wide, so a
// worker round-trip would dominate the ~1 ms compute). The JS kernel in
// js/calculation-engine.js is retained ONLY as bootstrap until the lazy first-synthesis load
// completes (and if load fails); once ready, applyOctaveSmoothingWasm
// delegates here.
const ashMainCoreState = { ex: null, mod: null, ready: null, failed: false };
function ashDetectMainSimd() {
  try {
    return WebAssembly.validate(new Uint8Array([
      0x00, 0x61, 0x73, 0x6d, 0x01, 0x00, 0x00, 0x00,
      0x01, 0x05, 0x01, 0x60, 0x00, 0x01, 0x7b,
      0x03, 0x02, 0x01, 0x00,
      0x0a, 0x16, 0x01, 0x14, 0x00, 0xfd, 0x0c,
      0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
      0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
      0x0b
    ]));
  } catch (_) { return false; }
}
// Disk-backed WASM cache (Cache Storage). The deployment serves assets
// with `must-revalidate`, so a plain fetch revalidates on every load and
// its timing varies with CDN/network state; cache entries bypass that and
// survive hard reloads (they are storage, not HTTP cache). Deliberately
// NOT paired with worker retention: on a hit the bytes are streamed from
// the cached Response into WebAssembly.compileStreaming and no ArrayBuffer
// copy is kept in the JS heap. The ?v= cache-buster plus the in-WASM ABI
// check guard against stale entries.
const ASH_CORE_CACHE_NAME = "ash-core-v2";
async function openWasmCache() {
  try {
    if (typeof caches === "undefined") return null;
    return await caches.open(ASH_CORE_CACHE_NAME);
  } catch (_) {
    return null;
  }
}
// Returns a Response (from cache or network), or throws on network failure.
async function fetchWasmResponse(url) {
  const cache = await openWasmCache();
  if (cache) {
    try {
      const hit = await cache.match(url);
      if (hit) return hit;
    } catch (_) {}
  }
  const res = await fetch(url);
  if (!res.ok) throw new Error(`WASM fetch failed (${res.status})`);
  if (cache) { try { await cache.put(url, res.clone()); } catch (_) {} }
  return res;
}
async function fetchWasmBytes(url) {
  const res = await fetchWasmResponse(url);
  return await res.arrayBuffer();
}

function initAshMainCore() {
  if (ashMainCoreState.ex) return Promise.resolve(ashMainCoreState.ex);
  // Re-instantiate after an idle drop (session.release): the compiled
  // Module is kept for worker sharing, only the Instance (linear memory)
  // was released. Instantiation is ~ms and needs no fetch/compile.
  if (ashMainCoreState.mod) {
    try {
      const instance = new WebAssembly.Instance(ashMainCoreState.mod, {});
      instance.exports.init();
      ashMainCoreState.ex = instance.exports;
      ashMainCoreState.scratchIn = null;
      ashMainCoreState.scratchOut = null;
      ashMainCoreState.scratchCap = 0;
      return Promise.resolve(ashMainCoreState.ex);
    } catch (_) { /* fall through to the load path */ }
  }
  if (ashMainCoreState.failed) return Promise.resolve(null);
  if (!ashMainCoreState.ready) {
    ashMainCoreState.ready = (async () => {
      try {
        // SIMD-only build (scalar variants dropped): hard-require simd128.
        if (!ashDetectMainSimd()) throw new Error("ash-core requires WebAssembly SIMD (simd128) — please use a current browser");
        const file = "ash-core-simd.wasm";
        const qs = ASH_WORKER_SCRIPT_VERSION ? `?v=${ASH_WORKER_SCRIPT_VERSION}` : "";
        const url = new URL(`vendor/ash-core/${file}${qs}`, document.baseURI).href;
        const res = await fetchWasmResponse(url);
        let mod;
        if (typeof WebAssembly.compileStreaming === "function") {
          try { mod = await WebAssembly.compileStreaming(res.clone()); } catch (_) { mod = null; }
        }
        if (!mod) {
          // Drop the byte buffer immediately after compiling: the module
          // (V8 code space) is all we keep.
          const bytes = await res.arrayBuffer();
          mod = await WebAssembly.compile(bytes);
        }
        const instance = await WebAssembly.instantiate(mod, {});
        const ex = instance.exports;
        if (!ex || typeof ex.abi_version !== "function" || ex.abi_version() !== 2) throw new Error("ash-core ABI mismatch (want 2)");
        ex.init();
        ashMainCoreState.mod = mod;
        ashMainCoreState.ex = ex;
        // Share the compiled module with any already-spawned workers
        if (ashWorkerPool.recs) {
          for (const rec of ashWorkerPool.recs) {
            if (!rec.failed) { try { rec.w.postMessage({ type: "initWasmModule", module: mod }); } catch (_) {} }
          }
        }
        return ex;
      } catch (err) {
        ashMainCoreState.failed = true;
        try { console.warn("ash-core main-thread unavailable:", err); } catch (_) {}
        try { if (typeof showToast === "function") showToast(`Audio engine core unavailable: ${err?.message || err}`, "error"); } catch (_) {}
        return null;
      }
    })();
  }
  return ashMainCoreState.ready;
}
// The main-thread Instance is RETAINED for the page lifetime once created:
// the synchronous analyzer/IR-prep paths (recalculateAll, prepareBrirEffeTune,
// spectra) have no JS fallbacks (2026-12-24 round 2), so dropping it after a
// synthesis session broke every subsequent recalc/playback until re-init.
// Idle cost is one instance's linear memory (boot gate retains it anyway);
// workers still tear down on release/idle.

// Warm the compiled Module early (listener-load time): fetch+compile overlaps
// the dataset load and workers spawned later receive the shared Module.
function warmAshCoreModule() {
  if (ashMainCoreState.mod || ashMainCoreState.ready) return ashMainCoreState.ready;
  return initAshMainCore();
}
function showToast(message, type = "info") {
  const container = document.getElementById("toastContainer");
  if (!container) return;
  const styles = {
    success: "bg-emerald-500/20 border-emerald-300/45 text-emerald-100",
    error: "bg-rose-500/[0.22] border-rose-300/45 text-rose-100",
    warn: "bg-amber-500/[0.22] border-amber-300/45 text-amber-100",
    info: "bg-sky-500/[0.18] border-sky-300/40 text-sky-100"
  };
  const el = document.createElement("div");
  el.className = `pointer-events-auto lg-pill px-4 py-2.5 text-xs font-medium shadow-2xl transition-all duration-300 max-w-sm ${styles[type] || styles.info}`;
  el.style.transform = "translateY(10px) scale(0.96)";
  el.style.opacity = "0";
  el.textContent = message;
  container.appendChild(el);
  requestAnimationFrame(() => {
    el.style.opacity = "1";
    el.style.transform = "translateY(0) scale(1)";
  });
  setTimeout(() => {
    el.style.opacity = "0";
    el.style.transform = "translateY(8px) scale(0.96)";
    setTimeout(() => el.remove(), 260);
  }, 3600);
}

// Returns true once per `ms` window — callers await a UI yield when it
// fires, keeping meters/progress responsive during long synchronous loops.
// Scheduling only: does not affect any computed values.
// DSP design/evaluation delegates (formerly js/dsp-utilities.js, deleted
// with the boot gate: ash-core is awaited before first use).
function computeBiquadCoeffs(type, f0, gainDb, q, fs) {
  const t = (type || "pk").toLowerCase();
  if (RBJ_TYPE_CODE_MAP[t] !== undefined) {
    const wc = designBiquadWasm(RBJ_TYPE_CODE_MAP[t], f0, gainDb, q, fs);
    if (wc) return wc;
  }
  throw new Error("ash-core unavailable (biquad design)");
}
function computeFirstOrderShelfCoeffs(fc, gainDb, fs) {
  const wc = firstOrderShelfWasm(fc, gainDb, fs);
  if (wc) return wc;
  throw new Error("ash-core unavailable (first-order shelf design)");
}
function evalFirstOrderIirMagDb(c, f, fs) {
  const w = evalFirstOrderDbWasm(c.b0, c.b1, c.a1, f, fs);
  if (w !== null && w !== undefined) return w;
  throw new Error("ash-core unavailable (first-order evaluation)");
}
function createLogPchipInterpolator(rawPoints) {
  if (!rawPoints || !rawPoints.length) return () => 0.0;
  return function evalAt(freq) {
    const r = evalPchipBatchWasm(rawPoints, [freq]);
    if (r) return r[0];
    throw new Error("ash-core unavailable (PCHIP evaluation)");
  };
}
function evalTiltEqGridDb(f0, sl, fs) {
  const out = new Float64Array(GRID_SIZE);
  if (Math.abs(sl) <= 1e-6) return out;
  const pivot = Math.max(1.0, Number(f0) || 1000.0);
  const shelfFreqs = [28, 79, 224, 632, 1789, 5060, 14310];
  const shelfGainDb = Math.max(-24, Math.min(24, 1.5 * sl));
  const shelves = shelfFreqs.map((fc) => computeFirstOrderShelfCoeffs(fc, shelfGainDb, fs));
  let cascade1kDb = 0.0;
  for (const s of shelves) cascade1kDb += evalFirstOrderIirMagDb(s, 1000.0, fs);
  const target1kDb = sl * Math.log2(1000.0 / pivot);
  const trimDb = Math.max(-36, Math.min(36, target1kDb - cascade1kDb));
  const coeffFlat = new Float64Array(shelves.length * 3);
  shelves.forEach((s, i) => { coeffFlat[i * 3] = s.b0; coeffFlat[i * 3 + 1] = s.b1; coeffFlat[i * 3 + 2] = s.a1; });
  if (evalTiltGridDbWasm(coeffFlat, trimDb, freqGrid, fs, out)) return out;
  throw new Error("ash-core unavailable (tilt grid evaluation)");
}
function evalCrossfeedGridDb(lv, dl, lf, fs) {
  const out = new Float64Array(GRID_SIZE);
  const xGain = Math.pow(10.0, (lv ?? -7.8) / 20.0);
  const fc = Math.max(20, Math.min(fs * 0.48, lf ?? 634));
  const K = Math.tan((Math.PI * fc) / fs);
  const b0 = K / (1.0 + K);
  const a1 = (K - 1.0) / (1.0 + K);
  if (evalCrossfeedGridDbWasm(xGain * xGain, b0, a1, freqGrid, fs, out)) return out;
  throw new Error("ash-core unavailable (crossfeed grid evaluation)");
}
function makeUiYieldTimer(ms = 12) {
  let nextAt = performance.now() + ms;
  return () => {
    const now = performance.now();
    if (now < nextAt) return false;
    nextAt = now + ms;
    return true;
  };
}

function convolveF32MainWasm(a, b, outLen) {
  const ex = ashMainCoreState.ex;
  if (!ex || typeof ex.convolve_f32 !== "function") return null;
  const aLen = a.length, bLen = b.length;
  const oLen = outLen != null ? outLen : (aLen + bLen - 1);
  if (!aLen || !bLen || !oLen) return new Float64Array(oLen);
  const aPtr = ex.alloc_bytes(aLen * 4);
  const bPtr = ex.alloc_bytes(bLen * 4);
  const oPtr = ex.alloc_bytes(oLen * 4);
  try {
    new Float32Array(ex.memory.buffer, aPtr, aLen).set(a);
    new Float32Array(ex.memory.buffer, bPtr, bLen).set(b);
    ex.convolve_f32(aPtr, aLen, bPtr, bLen, oPtr, oLen);
    return Float64Array.from(new Float32Array(ex.memory.buffer, oPtr, oLen));
  } finally {
    try { ex.free_bytes(aPtr, aLen * 4); } catch (_) {}
    try { ex.free_bytes(bPtr, bLen * 4); } catch (_) {}
    try { ex.free_bytes(oPtr, oLen * 4); } catch (_) {}
  }
}

function sosFilterMainWasm(arr, sosSections, zeroPhase) {
  const ex = ashMainCoreState.ex;
  if (!ex || !sosSections || !sosSections.length) return null;
  const n = arr.length;
  if (!n) return new Float64Array(0);
  const sFlat = new Float64Array(sosSections.length * 5);
  for (let i = 0; i < sosSections.length; i++) {
    const s = sosSections[i];
    sFlat[i * 5] = s.b0; sFlat[i * 5 + 1] = s.b1; sFlat[i * 5 + 2] = s.b2; sFlat[i * 5 + 3] = s.a1; sFlat[i * 5 + 4] = s.a2;
  }
  const dPtr = ex.alloc_bytes(n * 4);
  const sPtr = ex.alloc_bytes(sFlat.byteLength);
  try {
    new Float32Array(ex.memory.buffer, dPtr, n).set(arr);
    new Float64Array(ex.memory.buffer, sPtr, sFlat.length).set(sFlat);
    if (zeroPhase) ex.sos_filtfilt_inplace(dPtr, n, sPtr, sosSections.length);
    else ex.sos_filter_inplace(dPtr, n, sPtr, sosSections.length);
    return Float64Array.from(new Float32Array(ex.memory.buffer, dPtr, n));
  } finally {
    try { ex.free_bytes(dPtr, n * 4); } catch (_) {}
    try { ex.free_bytes(sPtr, sFlat.byteLength); } catch (_) {}
  }
}

// Run `fn` with scratch space on the main-thread core's heap: `put(array)`
// copies an array in, `out(Type, n)` reserves output; both return pointers.
function withAshMainHeap(fn) {
  const ex = ashMainCoreState.ex;
  const held = [];
  const alloc = (bytes) => {
    const ptr = ex.alloc_bytes(bytes);
    held.push([ptr, bytes]);
    return ptr;
  };
  const heap = {
    put(arr) {
      const ptr = alloc(arr.byteLength);
      new arr.constructor(ex.memory.buffer, ptr, arr.length).set(arr);
      return ptr;
    },
    out: (Type, n) => alloc(n * Type.BYTES_PER_ELEMENT),
    read: (Type, ptr, n) => new Type(ex.memory.buffer, ptr, n).slice(),
  };
  try {
    return fn(ex, heap);
  } finally {
    for (const [ptr, bytes] of held) ex.free_bytes(ptr, bytes);
  }
}
const _ashMainRsTapsCache = new Map();
function gcdAsh(a, b) {
  a = Math.abs(a); b = Math.abs(b);
  while (b !== 0) { const t = a % b; a = b; b = t; }
  return a || 1;
}
function resampleExactMainWasm(arr, srcFs, dstFs) {
  const ex = ashMainCoreState.ex;
  if (!ex || typeof ex.resample_poly !== "function" || srcFs === dstFs) return null;
  let up = Math.round(dstFs), down = Math.round(srcFs);
  const g = gcdAsh(up, down);
  up = Math.trunc(up / g); down = Math.trunc(down / g);
  if (up === 1 && down === 1) return Float32Array.from(arr);
  const maxRate = Math.max(up, down);
  const halfLen = 10 * maxRate;
  const key = `${up}/${down}`;
  let taps = _ashMainRsTapsCache.get(key);
  if (!taps) {
    const h = kaiserLowpassMainWasm(2 * halfLen + 1, 1 / maxRate, 5.0);
    if (!h) return null;
    for (let i = 0; i < h.length; i++) h[i] *= up;
    taps = Float32Array.from(h);
    _ashMainRsTapsCache.set(key, taps);
  }
  const nIn = arr.length;
  const nOut = Math.floor((nIn * up) / down) + ((nIn * up) % down !== 0 ? 1 : 0);
  const targetLen = roundHalfEven((nIn * dstFs) / srcFs);
  const xPtr = ex.alloc_bytes(nIn * 4);
  const tPtr = ex.alloc_bytes(taps.byteLength);
  const oCap = Math.max(nOut, targetLen);
  const oPtr = ex.alloc_bytes(oCap * 4);
  try {
    new Float32Array(ex.memory.buffer, xPtr, nIn).set(arr);
    new Float32Array(ex.memory.buffer, tPtr, taps.length).set(taps);
    ex.resample_poly(xPtr, nIn, tPtr, taps.length, up, down, halfLen, oPtr, nOut);
    const out = new Float32Array(targetLen);
    out.set(new Float32Array(ex.memory.buffer, oPtr, Math.min(nOut, targetLen)));
    return out;
  } finally {
    try { ex.free_bytes(xPtr, nIn * 4); } catch (_) {}
    try { ex.free_bytes(tPtr, taps.byteLength); } catch (_) {}
    try { ex.free_bytes(oPtr, oCap * 4); } catch (_) {}
  }
}

function applyOctaveSmoothingWasm(dbArr, octaves, domain = "power") {
  const ex = ashMainCoreState.ex;
  if (!ex || typeof ex.octave_smoothing !== "function") return null;
  try {
    const n = dbArr.length;
    if (!n || typeof freqGrid === "undefined" || freqGrid.length < 2) return null;
    // Mirror the JS early exits without paying FFI/allocation cost:
    // smoothing effectively off -> let the JS kernel just copy.
    if (!octaves || octaves <= 1e-5) return null;
    const stepOct = Math.log2(freqGrid[1] / freqGrid[0]);
    const sigmaBins = (octaves / (2.0 * Math.sqrt(2.0 * Math.LN2))) / stepOct;
    if (!(sigmaBins >= 0.25)) return null;
    // Reused scratch (main thread is single-threaded; results are copied
    // out before returning, so callers own their arrays).
    const need = n * 8;
    if (!ashMainCoreState.scratchIn || ashMainCoreState.scratchCap < need) {
      if (ashMainCoreState.scratchIn) {
        try { ex.free_bytes(ashMainCoreState.scratchIn, ashMainCoreState.scratchCap); } catch (_) {}
        try { ex.free_bytes(ashMainCoreState.scratchOut, ashMainCoreState.scratchCap); } catch (_) {}
      }
      ashMainCoreState.scratchIn = ex.alloc_bytes(need);
      ashMainCoreState.scratchOut = ex.alloc_bytes(need);
      ashMainCoreState.scratchCap = need;
    }
    const inPtr = ashMainCoreState.scratchIn;
    const outPtr = ashMainCoreState.scratchOut;
    new Float64Array(ex.memory.buffer, inPtr, n).set(dbArr);
    ex.octave_smoothing(inPtr, n, stepOct, octaves, domain === "power" ? 1 : 0, outPtr);
    return Float64Array.from(new Float64Array(ex.memory.buffer, outPtr, n));
  } catch (err) {
    try { console.warn("ash-core octave smoothing failed, JS kernel:", err); } catch (_) {}
    return null;
  }
}

// ---- Analyzer kernels (ash-core additive exports, js/dsp-utilities.js + js/brir-fft-and-parsers.js ports) ----
// Synchronous main-thread wrappers: return false/null only when the instance
// is not live yet (boot compile window, or hard load failure). Callers treat
// a miss as a hard error — the instance is retained for the page lifetime
// once loaded (no JS kernels remain).
// Scratch/trig tables are cached by array identity in grow-only WASM slots.
function ashAnalyzerState(ex) {
  let s = ashMainCoreState.analyzerScratch;
  if (!s || s.ex !== ex) {
    s = ashMainCoreState.analyzerScratch = { ex, slots: {}, trigKey: null, trigPtrs: null, freqKey: null, freqLen: 0, freqPtr: 0 };
  }
  return s;
}
function ashScratchSlot(ex, name, need) {
  const s = ashAnalyzerState(ex);
  let slot = s.slots[name];
  if (!slot || slot.cap < need) {
    if (slot) { try { ex.free_bytes(slot.ptr, slot.cap); } catch (_) {} }
    slot = s.slots[name] = { ptr: ex.alloc_bytes(need), cap: need };
  }
  return slot.ptr;
}
function ashTrigPtrs(ex, cosW, sinW, cos2W, sin2W, n) {
  const s = ashAnalyzerState(ex);
  const key = s.trigKey;
  if (key && key[0] === cosW && key[1] === sinW && key[2] === cos2W && key[3] === sin2W && key[4] === n) return s.trigPtrs;
  if (s.trigPtrs) { for (const p of s.trigPtrs) { try { ex.free_bytes(p.ptr, p.cap); } catch (_) {} } }
  const arrs = [cosW, sinW, cos2W, sin2W];
  s.trigPtrs = arrs.map((a) => {
    const ptr = ex.alloc_bytes(n * 8);
    new Float64Array(ex.memory.buffer, ptr, n).set(a.subarray(0, n));
    return { ptr, cap: n * 8 };
  });
  s.trigKey = [cosW, sinW, cos2W, sin2W, n];
  return s.trigPtrs;
}
function ashFreqPtr(ex, freqs) {
  const s = ashAnalyzerState(ex);
  if (s.freqKey === freqs && s.freqLen === freqs.length) return s.freqPtr;
  if (s.freqPtr) { try { ex.free_bytes(s.freqPtr, s.freqCap); } catch (_) {} }
  const ptr = ex.alloc_bytes(freqs.length * 8);
  new Float64Array(ex.memory.buffer, ptr, freqs.length).set(freqs);
  s.freqKey = freqs; s.freqLen = freqs.length; s.freqPtr = ptr; s.freqCap = freqs.length * 8;
  return ptr;
}
function evalBiquadGridDbWasm(c, cosW, sinW, cos2W, sin2W, out, accumulate) {
  const ex = ashMainCoreState.ex;
  if (!ex || typeof ex.eval_biquad_grid_db !== "function") return false;
  try {
    const n = out.length;
    const t = ashTrigPtrs(ex, cosW, sinW, cos2W, sin2W, n);
    const cPtr = ashScratchSlot(ex, "bqCoeff", 40);
    const oPtr = ashScratchSlot(ex, "bqOut", n * 8);
    new Float64Array(ex.memory.buffer, cPtr, 5).set([c.b0, c.b1, c.b2, c.a1, c.a2]);
    if (accumulate) new Float64Array(ex.memory.buffer, oPtr, n).set(out);
    ex.eval_biquad_grid_db(cPtr, t[0].ptr, t[1].ptr, t[2].ptr, t[3].ptr, n, oPtr, accumulate ? 1 : 0);
    out.set(new Float64Array(ex.memory.buffer, oPtr, n));
    return true;
  } catch (_) { return false; }
}
function evalBiquadGridDbFreqsWasm(c, freqs, fs, out, accumulate) {
  const ex = ashMainCoreState.ex;
  if (!ex || typeof ex.eval_biquad_grid_db_freqs !== "function") return false;
  try {
    const n = out.length;
    const fPtr = ashFreqPtr(ex, freqs);
    const cPtr = ashScratchSlot(ex, "bqCoeff", 40);
    const oPtr = ashScratchSlot(ex, "bqOut", n * 8);
    new Float64Array(ex.memory.buffer, cPtr, 5).set([c.b0, c.b1, c.b2, c.a1, c.a2]);
    if (accumulate) new Float64Array(ex.memory.buffer, oPtr, n).set(out);
    ex.eval_biquad_grid_db_freqs(cPtr, fPtr, fs, n, oPtr, accumulate ? 1 : 0);
    out.set(new Float64Array(ex.memory.buffer, oPtr, n));
    return true;
  } catch (_) { return false; }
}
function evalTiltGridDbWasm(coeffFlat, trimDb, freqs, fs, out) {
  const ex = ashMainCoreState.ex;
  if (!ex || typeof ex.eval_tilt_grid_db !== "function") return false;
  try {
    const n = out.length;
    const fPtr = ashFreqPtr(ex, freqs);
    const cPtr = ashScratchSlot(ex, "tiltCoeff", coeffFlat.length * 8);
    const oPtr = ashScratchSlot(ex, "tiltOut", n * 8);
    new Float64Array(ex.memory.buffer, cPtr, coeffFlat.length).set(coeffFlat);
    ex.eval_tilt_grid_db(cPtr, coeffFlat.length / 3, fPtr, fs, trimDb, n, oPtr);
    out.set(new Float64Array(ex.memory.buffer, oPtr, n));
    return true;
  } catch (_) { return false; }
}
function evalCrossfeedGridDbWasm(xGainSq, b0, a1, freqs, fs, out) {
  const ex = ashMainCoreState.ex;
  if (!ex || typeof ex.eval_crossfeed_grid_db !== "function") return false;
  try {
    const n = out.length;
    const fPtr = ashFreqPtr(ex, freqs);
    const oPtr = ashScratchSlot(ex, "xfOut", n * 8);
    ex.eval_crossfeed_grid_db(xGainSq, b0, a1, fPtr, fs, n, oPtr);
    out.set(new Float64Array(ex.memory.buffer, oPtr, n));
    return true;
  } catch (_) { return false; }
}
// B5 analyze_chain primary path (ash-core): the pure recalculateAll math
// in Rust, oracle-gated against the JS implementation in
// tests/r2-oracle.mjs. Returns null only when the core is not live yet
// (boot compile window) or inputs cannot be staged; the caller then
// falls through to the JS math below. Upmix71 surround graph mode is
// excluded by the caller (its JS hooks have Rust-side gap noted there).
function analyzeChainWasm() {
  const ex = ashMainCoreState.ex;
  if (!ex || typeof ex.analyze_chain !== "function" || typeof freqGrid === "undefined" || typeof state === "undefined") return null;
  const n = freqGrid.length;
  if (!n || n < 2) return null;
  const allocs = [];
  const allocBytes = (bytes) => {
    const need = Math.max(8, bytes);
    const ptr = ex.alloc_bytes(need);
    allocs.push([ptr, need]);
    return ptr;
  };
  const allocF64 = (arr) => {
    const ptr = allocBytes(arr.length * 8);
    new Float64Array(ex.memory.buffer, ptr, arr.length).set(arr);
    return ptr;
  };
  const allocText = (text) => {
    const bytes = new TextEncoder().encode(text || "");
    const ptr = allocBytes(bytes.byteLength);
    if (bytes.byteLength) new Uint8Array(ex.memory.buffer, ptr, bytes.byteLength).set(bytes);
    return { ptr, len: bytes.byteLength };
  };
  try {
    const iemL = state.iemPointsL || [];
    const iemR = state.iemPointsR || [];
    const presetJson = state.preset ? allocText(JSON.stringify(state.preset)) : { ptr: 0, len: 0 };
    const apoJson = state.apoOverlay ? allocText(JSON.stringify(state.apoOverlay)) : { ptr: 0, len: 0 };

    const spectra = state.brirGridSpectra;
    const brirLive = !!(state.brirLoaded && spectra);
    let spPtr = 0;
    if (brirLive) {
      const packed = new Float64Array(12 * n);
      const order = [];
      for (const key of ["LL", "LR", "RL", "RR"]) {
        const ch = spectra[key];
        if (!ch || !ch.re || !ch.im || !ch.magSq || ch.re.length < n || ch.im.length < n || ch.magSq.length < n) return null;
        order.push(ch.re, ch.im, ch.magSq);
      }
      order.forEach((arr, i) => packed.set(arr.subarray(0, n), i * n));
      spPtr = allocF64(packed);
    }

    // Surround aggregate (mode 1 = on/no-agg, 2 = packed magSqL||magSqR).
    let surroundMode = 0;
    let surroundPtr = 0;
    let surroundNormSq = 0;
    let surroundAgg = null;
    if (state.upmix71?.enabled) {
      surroundMode = 1;
      try {
        if (typeof computeUpmix71AggregateSpectra === "function") {
          surroundAgg = computeUpmix71AggregateSpectra();
        }
      } catch (_) { surroundAgg = null; }
      if (surroundAgg && surroundAgg.magSqL && surroundAgg.magSqR
        && surroundAgg.magSqL.length >= n && surroundAgg.magSqR.length >= n) {
        const packedS = new Float64Array(2 * n);
        packedS.set(surroundAgg.magSqL.subarray(0, n), 0);
        packedS.set(surroundAgg.magSqR.subarray(0, n), n);
        surroundPtr = allocF64(packedS);
        surroundNormSq = Number(surroundAgg.normSq) || 0;
        surroundMode = 2;
      }
    }

    const spec = SPEAKER_TARGETS[state.speakerTargetId || "olive_all"] || SPEAKER_TARGETS.olive_all;
    let targetKind = 0;
    let targetSlope = 0;
    let targetFPtr = 0;
    let targetDPtr = 0;
    let targetN = 0;
    if (spec?.points?.length) {
      targetKind = 2;
      targetN = spec.points.length;
      targetFPtr = allocF64(Float64Array.from(spec.points, (p) => p.f));
      targetDPtr = allocF64(Float64Array.from(spec.points, (p) => p.db));
    } else if (typeof spec?.evalAt === "function") {
      const probes = [20, 100, 1000, 7777, 20000];
      const vals = probes.map((f) => spec.evalAt(f));
      if (vals.every((v) => v === 0)) {
        targetKind = 0;
      } else {
        const slope = vals[2] === 0 ? (vals[4] - vals[0]) / (Math.log2(20000 / 1000) - Math.log2(20 / 1000)) : NaN;
        const matches = Number.isFinite(slope) && probes.every((f, i) => Math.abs(vals[i] - slope * Math.log2(Math.max(1e-3, f) / 1000)) < 1e-12);
        if (!matches) return null;
        targetKind = 1;
        targetSlope = slope;
      }
    } else return null;

    const needPreapo = !!state.visibleCurves?.preEqChain;
    const wantPaths = !!(state.visibleCurves?.brirPaths && brirLive);
    const out = (key, len) => {
      const ptr = allocBytes(len * 8);
      outPtrs[key] = ptr;
      return ptr;
    };
    const outPtrs = {};
    const read = (key, len) => Float64Array.from(new Float64Array(ex.memory.buffer, outPtrs[key], len));
    const rc = ex.analyze_chain(
      ashFreqPtr(ex, freqGrid), n,
      allocF64(Float64Array.from(iemL, (p) => p.f)), allocF64(Float64Array.from(iemL, (p) => p.db)), iemL.length,
      allocF64(Float64Array.from(iemR, (p) => p.f)), allocF64(Float64Array.from(iemR, (p) => p.db)), iemR.length,
      state.sampleRate || 48000,
      Number(state.smoothOctaves) || 0,
      state.smoothDomain === "power" ? 1 : 0,
      state.anchorMode === "linked" ? 1 : state.anchorMode === "independent" ? 2 : 0,
      Number(state.offsetTrimDb) || 0,
      presetJson.ptr, presetJson.len,
      apoJson.ptr, apoJson.len,
      brirLive ? 1 : 0,
      state.brirSumMode === "ipsi" ? 1 : state.brirSumMode === "coherent" ? 2 : 0,
      state.brirNorm1k ? 1 : 0,
      Number(state.dwPercent) || 0,
      spPtr,
      targetKind, targetSlope, targetFPtr, targetDPtr, targetN,
      needPreapo ? 1 : 0,
      wantPaths ? 1 : 0,
      out("baseL", n), out("baseR", n), out("netL", n), out("netR", n),
      out("finalL", n), out("finalR", n), out("target", n),
      needPreapo ? out("preApoR", n) : 0,
      wantPaths ? out("paths", 4 * n) : 0,
      out("meta", 8),
      out("rawNetL", n), out("rawNetR", n),
      surroundMode, surroundPtr, surroundNormSq
    );
    if (rc !== 1) return null;
    const metaArr = read("meta", 8);
    const pathsFlat = wantPaths ? read("paths", 4 * n) : null;
    const slicePath = (i) => pathsFlat ? pathsFlat.slice(i * n, (i + 1) * n) : null;
    return {
      computed: {
        baseL: read("baseL", n),
        baseR: read("baseR", n),
        netDspL: read("netL", n),
        netDspR: read("netR", n),
        preApoR: needPreapo ? read("preApoR", n) : null,
        finalL: read("finalL", n),
        finalR: read("finalR", n),
        targetCurve: read("target", n),
        brirPaths: wantPaths ? { LL: slicePath(0), LR: slicePath(1), RL: slicePath(2), RR: slicePath(3) } : null,
        surroundDf: (() => {
          // JS step 9b curve (wrapper-side; smoothing via ash kernel).
          if (!state.upmix71?.enabled || !surroundAgg?.avgMagSq) return null;
          try {
            const nSqA = surroundAgg.avgNormSq ?? surroundAgg.normSq;
            const arr = new Float64Array(n);
            for (let i = 0; i < n; i++) arr[i] = 10.0 * Math.log10(Math.max(1e-30, surroundAgg.avgMagSq[i] * nSqA));
            const sm = (typeof applyOctaveSmoothingWasm === "function")
              ? applyOctaveSmoothingWasm(arr, state.smoothOctaves, state.smoothDomain) : null;
            return { avg: sm || arr };
          } catch (_) { return null; }
        })(),
        targetRmseDb: metaArr[0],
        targetMatchPct: metaArr[1],
      },
      brirNormLinear: metaArr[6],
      meta: {
        leftFilterCount: metaArr[2],
        rightFilterCount: metaArr[3],
        hasBalance: metaArr[4] !== 0,
        balanceVal: metaArr[5],
        targetRmseDb: metaArr[0],
        targetMatchPct: metaArr[1],
        netDspL: read("rawNetL", n),
        netDspR: read("rawNetR", n),
      },
    };
  } catch (_) {
    return null;
  } finally {
    for (let i = allocs.length - 1; i >= 0; i--) {
      try { ex.free_bytes(allocs[i][0], allocs[i][1]); } catch (_) {}
    }
  }
}
// PEQ island bridge (ui-core peq_island.rs/peq_handlers.rs): the only
// JS-side state accessors the Rust island needs; handlers themselves
// live in Rust. `state` is a lexical global from targets-and-state.js,
// so accessors must be defined in a classic script like this one.
window.__peqBridge = {
  getPresetJson: () => JSON.stringify(state.preset || null),
  getApoJson: () => JSON.stringify(state.apoOverlay || null),
  getPresetObject: () => state.preset || null,
  setPresetObject: (v) => { state.preset = v || null; },
  setPresetFileName: (v) => { state.presetFileName = v || ""; },
  getApoObject: () => state.apoOverlay || null,
  getComputedObject: () => state.computed || null,
  getFreqGrid: () => freqGrid,
  getStateValue: (k) => state[k],
  // Live island (ui-core live_island.rs) state accessors:
  getLiveState: () => liveRoutingState,
  getAudioEngine: () => audioEngine,
  getAudioEl: () => audioEl,
  getEqDragState: () => eqDragState,
  getHoveredEqHandle: () => hoveredEqHandle || null,
  getTargetBoundsDb: () => TARGET_BOUNDS_DB,
  getNonGainTypes: () => [...NON_GAIN_FILTER_TYPES],
  // Formerly js/preset-library.js brirWavBlobFromState (R7 island move):
  getBrirWavBlob: async () => {
    try {
      if (!state.brirLoaded || !state.brirRawChannels) return null;
      const sr = state.sampleRate || 48000;
      const buf = await encode4chWavBuffer(state.brirRawChannels, sr, "32f", false);
      return buf ? new Blob([buf], { type: "audio/wav" }) : null;
    } catch (_) { return null; }
  },
};
// Main-corrections optimizer evaluation (js/main-corrections.js
// evaluateBands): one WASM call per candidate replaces the per-band eval
// loop + JS accumulation. Returns {loss, outCount, maxErrIdx,
// maxErrSigned} or null (JS fallback). bandsFlat: [f, g, q, typeCode]*n
// with typeCode 0=pk, 1=ls, 2=hs.
function fitEvalBandsWasm(lockedAvg, bMid, freqWeight, freqsSub, fs, bandsFlat, is1kMask, useAnchor, n1k) {
  const ex = ashMainCoreState.ex;
  if (!ex || typeof ex.fit_eval_bands !== "function") return null;
  try {
    const n = lockedAvg.length;
    const stageF64 = (name, arr) => {
      const ptr = ashScratchSlot(ex, name, Math.max(8, arr.length * 8));
      new Float64Array(ex.memory.buffer, ptr, arr.length).set(arr);
      return ptr;
    };
    const lPtr = stageF64("fitLocked", lockedAvg);
    const tPtr = stageF64("fitTarget", bMid);
    const wPtr = stageF64("fitWeight", freqWeight);
    const fPtr = ashFreqPtr(ex, freqsSub);
    const bPtr = stageF64("fitBands", bandsFlat);
    let mPtr = 0;
    if (useAnchor) {
      mPtr = ashScratchSlot(ex, "fitMask", n * 4);
      new Int32Array(ex.memory.buffer, mPtr, n).set(is1kMask);
    }
    const oPtr = ashScratchSlot(ex, "fitOut", 32);
    const ok = ex.fit_eval_bands(lPtr, tPtr, wPtr, fPtr, fs, n, bPtr, bandsFlat.length / 4, mPtr, useAnchor ? 1 : 0, n1k, oPtr);
    if (!ok) return null;
    const out = new Float64Array(ex.memory.buffer, oPtr, 4);
    return { loss: out[0], outCount: out[1], maxErrIdx: out[2], maxErrSigned: out[3] };
  } catch (_) { return null; }
}
// WAV decode (ash-core wav_info/wav_decode; js/brir-fft-and-parsers.js
// parseWavBuffer semantics, identical error messages). Throws on any
// failure (no JS decode fallback — ash-core is mandatory; its module is
// disk-cached after first load). Returns flat planar f32 channels.
async function decodeWavMainWasm(arrayBuffer) {
  const ex = await initAshMainCore();
  if (!ex || typeof ex.wav_info !== "function" || typeof ex.wav_decode !== "function") {
    throw new Error("ash-core unavailable for WAV decode");
  }
  const bytes = new Uint8Array(arrayBuffer);
  let inPtr = 0, metaPtr = 0, outPtr = 0, outBytes = 0;
  const freeAll = () => {
    try { if (inPtr) ex.free_bytes(inPtr, Math.max(8, bytes.byteLength)); } catch (_) {}
    try { if (metaPtr) ex.free_bytes(metaPtr, 64); } catch (_) {}
    try { if (outPtr) ex.free_bytes(outPtr, outBytes); } catch (_) {}
  };
  try {
    inPtr = ex.alloc_bytes(Math.max(8, bytes.byteLength));
    new Uint8Array(ex.memory.buffer, inPtr, bytes.byteLength).set(bytes);
    metaPtr = ex.alloc_bytes(64);
    const rc = ex.wav_info(inPtr, bytes.byteLength, metaPtr);
    const meta = new Float64Array(ex.memory.buffer, metaPtr, 8);
    const [sampleRate, numChannels, numFrames, audioFormat, bitsPerSample, dataOffset, frameBytes, bytesPerSample] = meta;
    if (rc === 1) throw new Error("File is too small to be a valid RIFF WAV.");
    if (rc === 2) throw new Error("Invalid RIFF/WAVE header.");
    if (rc === 3) throw new Error("Missing audio data or fmt chunk in WAV file.");
    if (rc !== 0) throw new Error(`Unsupported WAV encoding: format=${audioFormat}, bits=${bitsPerSample}`);
    const code = ex.wav_format_code(audioFormat, bitsPerSample);
    if (code < 0 && numFrames > 0) throw new Error(`Unsupported WAV encoding: format=${audioFormat}, bits=${bitsPerSample}`);
    outBytes = Math.max(8, numChannels * numFrames * 4);
    outPtr = ex.alloc_bytes(outBytes);
    ex.wav_decode(inPtr, bytes.byteLength, outPtr, numFrames, numChannels, dataOffset, frameBytes, bytesPerSample, code);
    const mem = ex.memory.buffer;
    const channels = [];
    for (let c = 0; c < numChannels; c++) {
      channels.push(Float32Array.from(new Float32Array(mem, outPtr + c * numFrames * 4, numFrames)));
    }
    return { sampleRate, numChannels, numFrames, channels };
  } finally {
    freeAll();
  }
}
// 4ch WAV encode (ash-core wav_encode_4ch; byte-identical to the former
// JS encoder). Returns an ArrayBuffer or null when unavailable.
async function encode4chWavMainWasm(channels, sampleRate, isFloat, clampToUnit) {
  const ex = await initAshMainCore();
  if (!ex || typeof ex.wav_encode_4ch !== "function" || !channels || channels.length < 4 || !channels[0]?.length) return null;
  const frames = channels[0].length;
  const cap = 44 + frames * (isFloat ? 16 : 12);
  let inPtr = 0, outPtr = 0;
  try {
    inPtr = ex.alloc_bytes(16 * frames);
    const flat = new Float32Array(ex.memory.buffer, inPtr, 4 * frames);
    for (let c = 0; c < 4; c++) flat.set(channels[c].subarray(0, frames), c * frames);
    outPtr = ex.alloc_bytes(cap);
    const n = ex.wav_encode_4ch(inPtr, frames, sampleRate, isFloat ? 1 : 0, clampToUnit ? 1 : 0, outPtr, cap);
    if (!(n > 0)) return null;
    return new Uint8Array(ex.memory.buffer, outPtr, n).slice().buffer;
  } catch (_) {
    return null;
  } finally {
    try { if (inPtr) ex.free_bytes(inPtr, 16 * frames); } catch (_) {}
    try { if (outPtr) ex.free_bytes(outPtr, cap); } catch (_) {}
  }
}
// RBJ design (ash-core design_biquad; js/dsp-utilities.js
// computeBiquadCoeffs semantics incl. clamps/defaults). Returns
// {b0,b1,b2,a1,a2} or null (JS fallback).
function designBiquadWasm(typeCode, f0, gainDb, q, fs) {
  const ex = ashMainCoreState.ex;
  if (!ex || typeof ex.design_biquad !== "function") return null;
  try {
    const oPtr = ashScratchSlot(ex, "rbjOut", 40);
    if (!ex.design_biquad(typeCode, Number(f0) || 0, Number(gainDb) || 0, Number(q) || 0, fs, oPtr)) return null;
    const o = new Float64Array(ex.memory.buffer, oPtr, 5);
    return { b0: o[0], b1: o[1], b2: o[2], a1: o[3], a2: o[4] };
  } catch (_) { return null; }
}
function firstOrderShelfWasm(fc, gainDb, fs) {
  const ex = ashMainCoreState.ex;
  if (!ex || typeof ex.first_order_shelf !== "function") return null;
  try {
    const oPtr = ashScratchSlot(ex, "shelfOut", 24);
    if (!ex.first_order_shelf(Number(fc) || 0, Number(gainDb) || 0, fs, oPtr)) return null;
    const o = new Float64Array(ex.memory.buffer, oPtr, 3);
    return { b0: o[0], b1: o[1], a1: o[2] };
  } catch (_) { return null; }
}
// PCHIP batch eval over query freqs (ash-core pchip_eval_batch mirrors
// createLogPchipInterpolator incl. filter/sort/dedup). Null -> JS fallback.
function evalPchipBatchWasm(points, queries) {
  const ex = ashMainCoreState.ex;
  if (!ex || typeof ex.pchip_eval_batch !== "function" || !points || !points.length || !queries?.length) return null;
  try {
    const n = points.length;
    const pf = new Float64Array(n), pdb = new Float64Array(n);
    for (let i = 0; i < n; i++) { pf[i] = points[i].f; pdb[i] = points[i].db; }
    const stage = (name, arr) => {
      const ptr = ashScratchSlot(ex, name, Math.max(8, arr.length * 8));
      new Float64Array(ex.memory.buffer, ptr, arr.length).set(arr);
      return ptr;
    };
    const fPtr = stage("pchipF", pf), dPtr = stage("pchipDb", pdb), qPtr = stage("pchipQ", queries);
    const oPtr = ashScratchSlot(ex, "pchipO", Math.max(8, queries.length * 8));
    if (!ex.pchip_eval_batch(fPtr, dPtr, n, qPtr, queries.length, oPtr)) return null;
    return Float64Array.from(new Float64Array(ex.memory.buffer, oPtr, queries.length));
  } catch (_) { return null; }
}
// Full coordinate descent in ash-core (fit_optimize; identical candidate
// order/acceptance to js/main-corrections.js). bandsFlat [f,g,q,typeCode]*n
// is copied in/out; returns metrics {loss,outCount,maxErrIdx,maxErrSigned}
// or null (JS fallback).
function fitOptimizeWasm(lockedAvg, bMid, freqWeight, freqsSub, fs, bandsFlat, is1kMask, useAnchor, n1k, passes) {
  const ex = ashMainCoreState.ex;
  if (!ex || typeof ex.fit_optimize !== "function") return null;
  try {
    const n = lockedAvg.length;
    const stageF64 = (name, arr) => {
      const ptr = ashScratchSlot(ex, name, Math.max(8, arr.length * 8));
      new Float64Array(ex.memory.buffer, ptr, arr.length).set(arr);
      return ptr;
    };
    const lPtr = stageF64("fitLocked", lockedAvg);
    const tPtr = stageF64("fitTarget", bMid);
    const wPtr = stageF64("fitWeight", freqWeight);
    const fPtr = ashFreqPtr(ex, freqsSub);
    const bPtr = stageF64("fitBands", bandsFlat);
    let mPtr = 0;
    if (useAnchor) {
      mPtr = ashScratchSlot(ex, "fitMask", n * 4);
      new Int32Array(ex.memory.buffer, mPtr, n).set(is1kMask);
    }
    const oPtr = ashScratchSlot(ex, "fitOut", 32);
    const ok = ex.fit_optimize(lPtr, tPtr, wPtr, fPtr, fs, n, bPtr, bandsFlat.length / 4, mPtr, useAnchor ? 1 : 0, n1k, passes, oPtr);
    if (!ok) return null;
    bandsFlat.set(new Float64Array(ex.memory.buffer, bPtr, bandsFlat.length));
    const out = new Float64Array(ex.memory.buffer, oPtr, 4);
    return { loss: out[0], outCount: out[1], maxErrIdx: out[2], maxErrSigned: out[3] };
  } catch (_) { return null; }
}
// ---- app-core (native/app-core, ABI 1): undo hashing, live decisions,
// MUSHRA bias math, share-link base64url. Loaded lazily/eagerly at boot
// alongside ash-core; wrappers return null when unavailable and callers
// surface an error or skip the tick (JS mirrors deleted, R7 finale).
const appCoreState = { ex: null, ready: null, failed: false };
function initAppCore() {
  if (appCoreState.ex) return Promise.resolve(appCoreState.ex);
  if (appCoreState.failed) return Promise.resolve(null);
  if (!appCoreState.ready) {
    appCoreState.ready = (async () => {
      try {
        const qs = ASH_WORKER_SCRIPT_VERSION ? `?v=${ASH_WORKER_SCRIPT_VERSION}` : "";
        const url = new URL(`vendor/app-core/app-core.wasm${qs}`, document.baseURI).href;
        const resp = await fetchWasmResponse(url);
        const bytes = await resp.arrayBuffer();
        const { instance } = await WebAssembly.instantiate(bytes, {});
        const ex = instance.exports;
        if (!ex || typeof ex.abi_version !== "function" || ex.abi_version() !== 1) throw new Error("app-core ABI mismatch (want 1)");
        ex.init?.();
        appCoreState.ex = ex;
        return ex;
      } catch (err) {
        appCoreState.failed = true;
        try { console.warn("app-core unavailable, JS fallbacks:", err); } catch (_) {}
        return null;
      }
    })();
  }
  return appCoreState.ready;
}
function appCoreEx() {
  const ex = appCoreState.ex;
  return ex && typeof ex.hash128 === "function" ? ex : null;
}
function appHash128(str) {
  const ex = appCoreEx();
  if (!ex) return null;
  try {
    const data = new TextEncoder().encode(str);
    const inPtr = ex.alloc_bytes(Math.max(8, data.byteLength));
    const outPtr = ex.alloc_bytes(24);
    try {
      new Uint8Array(ex.memory.buffer, inPtr, data.byteLength).set(data);
      if (!ex.hash128(inPtr, data.byteLength, outPtr)) return null;
      const o = new BigUint64Array(ex.memory.buffer, outPtr, 3);
      return `${o[0].toString(36)}.${o[1].toString(36)}.${o[2].toString(36)}`;
    } finally {
      try { ex.free_bytes(inPtr, Math.max(8, data.byteLength)); } catch (_) {}
      try { ex.free_bytes(outPtr, 24); } catch (_) {}
    }
  } catch (_) { return null; }
}
function appShelfBias(f, fc, gainDb, isHigh) {
  const ex = appCoreEx();
  return ex ? ex.shelf_bias(f, fc, gainDb, isHigh ? 1 : 0) : null;
}
function appBellBias(f, f0, gainDb, q) {
  const ex = appCoreEx();
  return ex ? ex.bell_bias(f, f0, gainDb, q) : null;
}
function appShouldAutoSuspend(ctxRunning, prefOn, liveActive, paused, idleMs) {
  const ex = appCoreEx();
  if (!ex || typeof ex.should_auto_suspend !== "function") return null;
  return ex.should_auto_suspend(ctxRunning ? 1 : 0, prefOn ? 1 : 0, liveActive ? 1 : 0, paused ? 1 : 0, idleMs) !== 0;
}
function appWedgeDecide(gateOpen, stateCode, hasLast, advanced, wallDeltaMs, outTsDelta, stuckCount, recoveryBusy, sinceRecoveryMs) {
  const ex = appCoreEx();
  if (!ex || typeof ex.wedge_decide !== "function") return null;
  return ex.wedge_decide(gateOpen ? 1 : 0, stateCode, hasLast ? 1 : 0, advanced, wallDeltaMs, outTsDelta, stuckCount, recoveryBusy ? 1 : 0, sinceRecoveryMs);
}
// R3 live-routing decisions (app-core live module). Same bootstrap
// convention as above: null means core unavailable -> caller defaults
// or aborts (JS mirrors deleted). SAB/MSTP transports are feature-detected in
// js/live-routing.js; there is no silent fallback in the audio path.
function appEncStr(s) {
  const ex = appCoreEx();
  const data = new TextEncoder().encode(String(s ?? ""));
  const ptr = ex.alloc_bytes(Math.max(8, data.byteLength));
  new Uint8Array(ex.memory.buffer, ptr, data.byteLength).set(data);
  return { ptr, len: data.byteLength };
}
function appFreeEnc(e) {
  try { appCoreEx()?.free_bytes(e.ptr, Math.max(8, e.len)); } catch (_) {}
}
function appCallText(fn, args) {
  const ex = appCoreEx();
  if (!ex || typeof fn !== "function") return null;
  try {
    const need = fn(...args, 0, 0);
    if (!(need > 0)) return null;
    const op = ex.alloc_bytes(need);
    try {
      const got = fn(...args, op, need);
      return new TextDecoder().decode(new Uint8Array(ex.memory.buffer, op, got).slice());
    } finally { try { ex.free_bytes(op, need); } catch (_) {} }
  } catch (_) { return null; }
}
function appLiveSavedIdentity(prefs, kind) {
  const ex = appCoreEx();
  if (!ex || typeof ex.live_saved_identity_json !== "function") return null;
  const e = appEncStr(JSON.stringify(prefs || {}));
  try {
    const text = appCallText(ex.live_saved_identity_json, [e.ptr, e.len, kind]);
    return text === null ? null : JSON.parse(text);
  } catch (_) { return null; } finally { appFreeEnc(e); }
}
function appMatchLiveDevice(devices, kind, saved) {
  const ex = appCoreEx();
  if (!ex || typeof ex.live_match_device !== "function") return null;
  const ed = appEncStr(JSON.stringify(devices || []));
  const ek = appEncStr(kind);
  const es = appEncStr(JSON.stringify(saved || {}));
  try {
    const rc = ex.live_match_device(ed.ptr, ed.len, ek.ptr, ek.len, es.ptr, es.len);
    return rc === -2 ? null : rc;
  } catch (_) { return null; } finally { appFreeEnc(ed); appFreeEnc(ek); appFreeEnc(es); }
}
function appLiveRestartDelay(attempt) {
  const ex = appCoreEx();
  return ex && typeof ex.live_restart_delay_ms === "function" ? ex.live_restart_delay_ms(attempt) : null;
}
function appProbeClassify(stateCode, dt, cdt, waitMs, shouldFlow) {
  const ex = appCoreEx();
  if (!ex || typeof ex.live_probe_classify !== "function") return null;
  return ex.live_probe_classify(stateCode, dt, cdt == null ? NaN : cdt, cdt == null ? 0 : 1, waitMs, shouldFlow ? 1 : 0);
}
function appLiveSettleWaitMs(appearedTs, nowMs) {
  const ex = appCoreEx();
  return ex && typeof ex.live_settle_wait_ms === "function" ? ex.live_settle_wait_ms(appearedTs, nowMs) : null;
}
function appEffectiveMeterFps(rawMeterFps, powerSaver, charging) {
  const ex = appCoreEx();
  if (!ex || typeof ex.live_effective_meter_fps !== "function") return null;
  const e = appEncStr(rawMeterFps == null ? "" : String(rawMeterFps));
  try {
    return ex.live_effective_meter_fps(e.ptr, e.len, powerSaver ? 1 : 0, charging == null ? -1 : (charging ? 1 : 0));
  } catch (_) { return null; } finally { appFreeEnc(e); }
}
function appMeterGapMs(fpsSetting, hidden, silentLong) {
  const ex = appCoreEx();
  if (!ex || typeof ex.live_meter_gap_ms !== "function") return null;
  return ex.live_meter_gap_ms(fpsSetting | 0, hidden ? 1 : 0, silentLong ? 1 : 0);
}
const APP_LIVE_HINTS = ["interactive", "playback", "balanced", "default"];
function appLiveCtxPrefs(rawSettings) {
  const ex = appCoreEx();
  if (!ex || typeof ex.live_ctx_prefs !== "function") return null;
  const e = appEncStr(rawSettings || "");
  const op = ex.alloc_bytes(8);
  try {
    if (!ex.live_ctx_prefs(e.ptr, e.len, op)) return null;
    const o = new Int32Array(ex.memory.buffer, op, 2);
    return { sampleRate: o[0], latencyHint: APP_LIVE_HINTS[o[1]] || "interactive" };
  } catch (_) { return null; } finally {
    appFreeEnc(e);
    try { ex.free_bytes(op, 8); } catch (_) {}
  }
}
function appLiveGumConstraints(deviceId, sampleRate) {
  const ex = appCoreEx();
  if (!ex || typeof ex.live_gum_constraints_json !== "function") return null;
  const e = appEncStr(deviceId || "");
  try {
    const text = appCallText(ex.live_gum_constraints_json, [e.ptr, e.len, deviceId ? 1 : 0, sampleRate]);
    if (text === null) return null;
    const obj = JSON.parse(text);
    if (obj && obj.deviceId === null) delete obj.deviceId; // JS passes undefined here
    return obj;
  } catch (_) { return null; } finally { appFreeEnc(e); }
}
function appLiveAutoStart(wasActive, savedIsMushra, uiIsMushra) {
  const ex = appCoreEx();
  if (!ex || typeof ex.live_auto_start !== "function") return null;
  return ex.live_auto_start(wasActive ? 1 : 0, savedIsMushra ? 1 : 0, uiIsMushra ? 1 : 0) !== 0;
}
function appLiveWakeLockWant(keepAwakePref, liveActive) {
  const ex = appCoreEx();
  if (!ex || typeof ex.live_wake_lock_want !== "function") return null;
  return ex.live_wake_lock_want(keepAwakePref ? 1 : 0, liveActive ? 1 : 0) !== 0;
}
// R7 graph interaction math (app-core graph module, oracle Part 5):
// zoom/pan/inverse mapping/nearest handle. Null -> no-op (boot window).
function appGraphZoomY(yMin, yMax, zoomIn) {
  const ex = appCoreEx();
  if (!ex || typeof ex.graph_zoom_y !== "function") return null;
  const op = ex.alloc_bytes(16);
  try {
    if (!ex.graph_zoom_y(yMin, yMax, zoomIn ? 1 : 0, op)) return null;
    const o = new Float64Array(ex.memory.buffer, op, 2);
    return [o[0], o[1]];
  } catch (_) { return null; } finally { try { ex.free_bytes(op, 16); } catch (_) {} }
}
function appGraphPan(fMin0, fMax0, yMin0, yMax0, dx, dy, plotW, plotH) {
  const ex = appCoreEx();
  if (!ex || typeof ex.graph_pan_view !== "function") return null;
  const op = ex.alloc_bytes(32);
  try {
    if (!ex.graph_pan_view(fMin0, fMax0, yMin0, yMax0, dx, dy, plotW, plotH, op)) return null;
    const o = new Float64Array(ex.memory.buffer, op, 4);
    return [o[0], o[1], o[2], o[3]];
  } catch (_) { return null; } finally { try { ex.free_bytes(op, 32); } catch (_) {} }
}
function appGraphXToFreq(x, fMin, fMax, width) {
  const ex = appCoreEx();
  return (ex && typeof ex.graph_x_to_freq === "function") ? ex.graph_x_to_freq(x, fMin, fMax, width) : null;
}
function appGraphYToDb(y, yMin, yMax, height) {
  const ex = appCoreEx();
  return (ex && typeof ex.graph_y_to_db === "function") ? ex.graph_y_to_db(y, yMin, yMax, height) : null;
}
function appGraphFftMap(bins, freqs, binHz, out) {
  const ex = appCoreEx();
  if (!ex || typeof ex.graph_fft_map !== "function" || !bins?.length || !freqs?.length || !out?.length) return null;
  const inPtr = ex.alloc_bytes(Math.max(8, bins.byteLength));
  const outPtr = ex.alloc_bytes(Math.max(8, out.length * 8));
  try {
    new Float32Array(ex.memory.buffer, inPtr, bins.length).set(bins);
    if (!ex.graph_fft_map(inPtr, bins.length, ashFreqPtrForAppCore(ex, freqs), freqs.length, binHz, outPtr)) return null;
    out.set(new Float64Array(ex.memory.buffer, outPtr, out.length));
    return true;
  } catch (_) { return null; } finally {
    try { ex.free_bytes(inPtr, Math.max(8, bins.byteLength)); } catch (_) {}
    try { ex.free_bytes(outPtr, Math.max(8, out.length * 8)); } catch (_) {}
  }
}
// ashFreqPtr caches in ash-core scratch state; app-core instance needs
// its own staging (same helper shape, separate cache slot via ex check).
function ashFreqPtrForAppCore(ex, freqs) {
  const s = ashMainCoreState.appFreqCache;
  if (s && s.ex === ex && s.key === freqs && s.len === freqs.length) return s.ptr;
  if (s) { try { ex.free_bytes(s.ptr, s.cap); } catch (_) {} }
  const ptr = ex.alloc_bytes(freqs.length * 8);
  new Float64Array(ex.memory.buffer, ptr, freqs.length).set(freqs);
  ashMainCoreState.appFreqCache = { ex, key: freqs, len: freqs.length, ptr, cap: freqs.length * 8 };
  return ptr;
}
function appGraphNearest(mx, my, points) {
  const ex = appCoreEx();
  if (!ex || typeof ex.graph_nearest_handle !== "function" || !points?.length) return null;
  const flat = new Float64Array(points.length * 2);
  points.forEach((p, i) => { flat[i * 2] = Array.isArray(p) ? p[0] : p.x; flat[i * 2 + 1] = Array.isArray(p) ? p[1] : p.y; });
  const ptr = ex.alloc_bytes(Math.max(8, flat.byteLength));
  try {
    new Float64Array(ex.memory.buffer, ptr, flat.length).set(flat);
    return ex.graph_nearest_handle(mx, my, ptr, points.length);
  } catch (_) { return null; } finally { try { ex.free_bytes(ptr, Math.max(8, flat.byteLength)); } catch (_) {} }
}
// R7 undo decisions (app-core undo module, oracle-gated): poll gating,
// burst coalescing, diff labels. Null -> skip tick / generic label.
function appUndoPollDecision(applying, suppress, hasLast, hidden, version, seen, tick) {
  const ex = appCoreEx();
  if (!ex || typeof ex.undo_poll_decision !== "function") return null;
  try { return ex.undo_poll_decision(applying ? 1 : 0, suppress ? 1 : 0, hasLast ? 1 : 0, hidden ? 1 : 0, version, seen, tick); }
  catch (_) { return null; }
}
function appUndoShouldPush(topLabel, label, nowMs, lastPushMs) {
  const ex = appCoreEx();
  if (!ex || typeof ex.undo_should_push !== "function") return null;
  const et = appEncStr(topLabel || "");
  const el = appEncStr(label || "");
  try { return ex.undo_should_push(topLabel ? et.ptr : 0, et.len, el.ptr, el.len, nowMs, lastPushMs) !== 0; }
  catch (_) { return null; } finally { appFreeEnc(et); appFreeEnc(el); }
}
function appUndoDiffLabel(prev, cur) {
  const ex = appCoreEx();
  if (!ex || typeof ex.undo_diff_label_json !== "function") return null;
  const sameCh = prev.chRef === cur.chRef;
  const wrap = (s, tag) => ({ j: s.j, b: s.b, _chRef: tag });
  const ep = appEncStr(JSON.stringify(wrap(prev, 0)));
  const ec = appEncStr(JSON.stringify(wrap(cur, sameCh ? 0 : 1)));
  try { return appCallText(ex.undo_diff_label_json, [ep.ptr, ep.len, ec.ptr, ec.len]); }
  catch (_) { return null; } finally { appFreeEnc(ep); appFreeEnc(ec); }
}
// R7 exporters (app-core exporters module): preset/APO/CSV text builders
// in Rust (oracle-gated in tests/r2-oracle.mjs). Null -> error toast in
// js/export-handlers.js.
function appCallJsonText(fn, args) {
  const text = appCallText(fn, args);
  return text === null ? null : JSON.parse(text);
}
function appPresetExport(presetObj, timestampMs) {
  const ex = appCoreEx();
  if (!ex || typeof ex.preset_export_json !== "function") return null;
  const e = appEncStr(JSON.stringify(presetObj ?? null));
  try { return appCallJsonText(ex.preset_export_json, [e.ptr, e.len, timestampMs]); }
  catch (_) { return null; } finally { appFreeEnc(e); }
}
function appApoExport(presetObj, overlayObj) {
  const ex = appCoreEx();
  if (!ex || typeof ex.apo_export_text !== "function") return null;
  const ep = appEncStr(JSON.stringify(presetObj ?? null));
  const eo = appEncStr(JSON.stringify(overlayObj ?? {}));
  try { return appCallText(ex.apo_export_text, [ep.ptr, ep.len, eo.ptr, eo.len]); }
  catch (_) { return null; } finally { appFreeEnc(ep); appFreeEnc(eo); }
}
function appCsvExport() {
  const ex = appCoreEx();
  if (!ex || typeof ex.csv_export_text !== "function" || typeof state === "undefined" || !state.computed) return null;
  const c = state.computed;
  const arrs = [freqGrid, c.baseL, c.baseR, c.netDspL, c.netDspR, c.finalL, c.finalR, c.targetCurve];
  if (arrs.some((a) => !a || a.length < GRID_SIZE)) return null;
  const ptrs = [];
  try {
    const staged = arrs.map((a) => {
      const ptr = ex.alloc_bytes(Math.max(8, GRID_SIZE * 8));
      new Float64Array(ex.memory.buffer, ptr, GRID_SIZE).set(a.subarray(0, GRID_SIZE));
      ptrs.push(ptr);
      return ptr;
    });
    return appCallText(ex.csv_export_text, [...staged, GRID_SIZE]);
  } catch (_) { return null; } finally {
    for (const p of ptrs) { try { ex.free_bytes(p, Math.max(8, GRID_SIZE * 8)); } catch (_) {} }
  }
}
// R1 rkyv catalog assets (app-core assets module): built-in ASH spaces /
// datasets as JSON. Replaces the generated js/ash-catalog.js payload.
function appCatalogSpaces() {
  const ex = appCoreEx();
  if (!ex || typeof ex.catalog_spaces_json !== "function") return null;
  const text = appCallText(ex.catalog_spaces_json, []);
  return text === null ? null : JSON.parse(text);
}
function appCatalogDatasets(kind) {
  const ex = appCoreEx();
  if (!ex || typeof ex.catalog_datasets_json !== "function") return null;
  const text = appCallText(ex.catalog_datasets_json, [kind]);
  return text === null ? null : JSON.parse(text);
}
function appB64urlEncode(bytes) {
  const ex = appCoreEx();
  if (!ex || typeof ex.b64url_encode !== "function") return null;
  try {
    const inPtr = ex.alloc_bytes(Math.max(8, bytes.byteLength));
    const cap = Math.ceil(bytes.byteLength / 3) * 4 + 4;
    const outPtr = ex.alloc_bytes(cap);
    try {
      new Uint8Array(ex.memory.buffer, inPtr, bytes.byteLength).set(bytes);
      const n = ex.b64url_encode(inPtr, bytes.byteLength, outPtr, cap);
      if (!(n >= 0)) return null;
      return new TextDecoder().decode(new Uint8Array(ex.memory.buffer, outPtr, n).slice());
    } finally {
      try { ex.free_bytes(inPtr, Math.max(8, bytes.byteLength)); } catch (_) {}
      try { ex.free_bytes(outPtr, cap); } catch (_) {}
    }
  } catch (_) { return null; }
}
function appB64urlDecode(str) {
  const ex = appCoreEx();
  if (!ex || typeof ex.b64url_decode !== "function") return null;
  try {
    const data = new TextEncoder().encode(str);
    const inPtr = ex.alloc_bytes(Math.max(8, data.byteLength));
    const cap = Math.ceil(data.byteLength * 3 / 4) + 4;
    const outPtr = ex.alloc_bytes(cap);
    try {
      new Uint8Array(ex.memory.buffer, inPtr, data.byteLength).set(data);
      const n = ex.b64url_decode(inPtr, data.byteLength, outPtr, cap);
      if (!(n >= 0)) return null;
      return new Uint8Array(ex.memory.buffer, outPtr, n).slice();
    } finally {
      try { ex.free_bytes(inPtr, Math.max(8, data.byteLength)); } catch (_) {}
      try { ex.free_bytes(outPtr, cap); } catch (_) {}
    }
  } catch (_) { return null; }
}
function evalFirstOrderDbWasm(b0, b1, a1, f, fs) {
  const ex = ashMainCoreState.ex;
  if (!ex || typeof ex.eval_first_order_db !== "function") return null;
  try { return ex.eval_first_order_db(b0, b1, a1, f, fs); } catch (_) { return null; }
}
function evalBiquadComplexWasm(c, freqs, fs, outRe, outIm, outMagSq) {
  const ex = ashMainCoreState.ex;
  if (!ex || typeof ex.eval_biquad_complex_freqs !== "function") return false;
  try {
    const n = freqs.length;
    const fPtr = ashFreqPtr(ex, freqs);
    const cPtr = ashScratchSlot(ex, "cxCoeff", 40);
    const rePtr = ashScratchSlot(ex, "cxRe", n * 8);
    const imPtr = ashScratchSlot(ex, "cxIm", n * 8);
    const msPtr = ashScratchSlot(ex, "cxMs", n * 8);
    new Float64Array(ex.memory.buffer, cPtr, 5).set([c.b0, c.b1, c.b2, c.a1, c.a2]);
    if (!ex.eval_biquad_complex_freqs(cPtr, fPtr, fs, n, rePtr, imPtr, msPtr)) return false;
    outRe.set(new Float64Array(ex.memory.buffer, rePtr, n));
    outIm.set(new Float64Array(ex.memory.buffer, imPtr, n));
    outMagSq.set(new Float64Array(ex.memory.buffer, msPtr, n));
    return true;
  } catch (_) { return false; }
}
const RBJ_TYPE_CODE_MAP = {
  pk: 0, peaking: 0, ls: 1, lowshelf: 1, lsc: 1, hs: 2, highshelf: 2, hsc: 2,
  lp: 3, lowpass: 3, hp: 4, highpass: 4, bp: 5, bandpass: 5,
  no: 6, notch: 6, ap: 7, allpass: 7
};
function fitRefitWasm(curvesFlat, targetDb, bandsFlat, indices, passes, fs, cosW, sinW, cos2W, sin2W) {
  const ex = ashMainCoreState.ex;
  if (!ex || typeof ex.fit_refit !== "function") return null;
  try {
    const nPts = targetDb.length;
    const nBands = bandsFlat.length / 4;
    const stage = (name, arr, Type = Float64Array) => {
      const ptr = ashScratchSlot(ex, name, Math.max(8, arr.length * Type.BYTES_PER_ELEMENT));
      new Type(ex.memory.buffer, ptr, arr.length).set(arr);
      return ptr;
    };
    const curvesPtr = stage("refitCurves", curvesFlat);
    const targetPtr = stage("refitTarget", targetDb);
    const bandsPtr = stage("refitBands", bandsFlat);
    const cosPtr = stage("refitCos", cosW), sinPtr = stage("refitSin", sinW);
    const cos2Ptr = stage("refitCos2", cos2W), sin2Ptr = stage("refitSin2", sin2W);
    let idxPtr = 0;
    if (indices && indices.length) idxPtr = stage("refitIdx", new Int32Array(indices), Int32Array);
    const oPtr = ashScratchSlot(ex, "refitOut", 16);
    const ok = ex.fit_refit(curvesPtr, targetPtr, bandsPtr, nBands, nPts, idxPtr, indices ? indices.length : 0, passes, fs, cosPtr, sinPtr, cos2Ptr, sin2Ptr, oPtr);
    if (!ok) return null;
    curvesFlat.set(new Float64Array(ex.memory.buffer, curvesPtr, curvesFlat.length));
    bandsFlat.set(new Float64Array(ex.memory.buffer, bandsPtr, bandsFlat.length));
    const o = new Float64Array(ex.memory.buffer, oPtr, 2);
    return { rmse: o[0], maxAbs: o[1] };
  } catch (_) { return null; }
}
// Synthesis tail kernels (ash-core df_average/df_invert/crop_abs_normalize/
// scale_f64_inplace/scale_to_f32/fade_delay_inplace; js/ash-synthesis.js
// loops). Alloc/free per call (one-shot generation sizes); null -> throw
// at call sites (fail-closed, boot gate awaits the core).
function dfAverageWasm(resultsArrays, half) {
  const ex = ashMainCoreState.ex;
  if (!ex || typeof ex.df_average !== "function" || !resultsArrays?.length) return null;
  let rPtr = 0, oPtr = 0;
  try {
    const total = resultsArrays.length * half;
    rPtr = ex.alloc_bytes(total * 8);
    const flat = new Float64Array(ex.memory.buffer, rPtr, total);
    resultsArrays.forEach((r, i) => flat.set(r.subarray(0, half), i * half));
    oPtr = ex.alloc_bytes(half * 8);
    const used = ex.df_average(rPtr, resultsArrays.length, half, oPtr);
    const avgMagDf = Float64Array.from(new Float64Array(ex.memory.buffer, oPtr, half));
    return { avgMagDf, used };
  } catch (_) { return null; }
  finally {
    try { if (rPtr) ex.free_bytes(rPtr, resultsArrays.length * half * 8); } catch (_) {}
    try { if (oPtr) ex.free_bytes(oPtr, half * 8); } catch (_) {}
  }
}
function dfInvertWasm(smDf, ctfAdj, retainDb, calibFactorUp) {
  const ex = ashMainCoreState.ex;
  if (!ex || typeof ex.df_invert !== "function") return null;
  const half = smDf.length;
  let sPtr = 0, aPtr = 0, rPtr = 0, oPtr = 0;
  try {
    const stage = (arr) => {
      const p = ex.alloc_bytes(Math.max(8, arr.length * 8));
      new Float64Array(ex.memory.buffer, p, arr.length).set(arr);
      return p;
    };
    sPtr = stage(smDf);
    if (ctfAdj) aPtr = stage(ctfAdj.subarray(0, half));
    if (retainDb) rPtr = stage(retainDb.subarray(0, half));
    oPtr = ex.alloc_bytes(half * 8);
    if (!ex.df_invert(sPtr, aPtr, rPtr, half, calibFactorUp, oPtr)) return null;
    return Float64Array.from(new Float64Array(ex.memory.buffer, oPtr, half));
  } catch (_) { return null; }
  finally {
    try { if (sPtr) ex.free_bytes(sPtr, Math.max(8, half * 8)); } catch (_) {}
    try { if (aPtr) ex.free_bytes(aPtr, Math.max(8, half * 8)); } catch (_) {}
    try { if (rPtr) ex.free_bytes(rPtr, Math.max(8, half * 8)); } catch (_) {}
    try { if (oPtr) ex.free_bytes(oPtr, half * 8); } catch (_) {}
  }
}
function cropAbsNormalizeWasm(sig) {
  const ex = ashMainCoreState.ex;
  if (!ex || typeof ex.crop_abs_normalize !== "function") return null;
  let sPtr = 0, oPtr = 0, pPtr = 0;
  try {
    sPtr = ex.alloc_bytes(Math.max(8, sig.length * 8));
    new Float64Array(ex.memory.buffer, sPtr, sig.length).set(sig);
    oPtr = ex.alloc_bytes(Math.max(8, sig.length * 8));
    pPtr = ex.alloc_bytes(8);
    if (!ex.crop_abs_normalize(sPtr, sig.length, oPtr, pPtr)) return null;
    return {
      abs: Float64Array.from(new Float64Array(ex.memory.buffer, oPtr, sig.length)),
      peak: new Float64Array(ex.memory.buffer, pPtr, 1)[0],
    };
  } catch (_) { return null; }
  finally {
    try { if (sPtr) ex.free_bytes(sPtr, Math.max(8, sig.length * 8)); } catch (_) {}
    try { if (oPtr) ex.free_bytes(oPtr, Math.max(8, sig.length * 8)); } catch (_) {}
    try { if (pPtr) ex.free_bytes(pPtr, 8); } catch (_) {}
  }
}
function scaleF64InplaceWasm(arr, scale) {
  const ex = ashMainCoreState.ex;
  if (!ex || typeof ex.scale_f64_inplace !== "function") return false;
  let p = 0;
  try {
    p = ex.alloc_bytes(Math.max(8, arr.length * 8));
    new Float64Array(ex.memory.buffer, p, arr.length).set(arr);
    if (!ex.scale_f64_inplace(p, arr.length, scale)) return false;
    arr.set(new Float64Array(ex.memory.buffer, p, arr.length));
    return true;
  } catch (_) { return false; }
  finally { try { if (p) ex.free_bytes(p, Math.max(8, arr.length * 8)); } catch (_) {} }
}
function divF64InplaceWasm(arr, divisor) {
  const ex = ashMainCoreState.ex;
  if (!ex || typeof ex.div_f64_inplace !== "function") return false;
  let p = 0;
  try {
    p = ex.alloc_bytes(Math.max(8, arr.length * 8));
    new Float64Array(ex.memory.buffer, p, arr.length).set(arr);
    if (!ex.div_f64_inplace(p, arr.length, divisor)) return false;
    arr.set(new Float64Array(ex.memory.buffer, p, arr.length));
    return true;
  } catch (_) { return false; }
  finally { try { if (p) ex.free_bytes(p, Math.max(8, arr.length * 8)); } catch (_) {} }
}
function scaleToF32Wasm(src, scale) {
  const ex = ashMainCoreState.ex;
  if (!ex || typeof ex.scale_to_f32 !== "function") return null;
  let sPtr = 0, oPtr = 0;
  try {
    sPtr = ex.alloc_bytes(Math.max(8, src.length * 8));
    new Float64Array(ex.memory.buffer, sPtr, src.length).set(src);
    oPtr = ex.alloc_bytes(Math.max(8, src.length * 4));
    if (!ex.scale_to_f32(sPtr, src.length, scale, oPtr)) return null;
    return Float32Array.from(new Float32Array(ex.memory.buffer, oPtr, src.length));
  } catch (_) { return null; }
  finally {
    try { if (sPtr) ex.free_bytes(sPtr, Math.max(8, src.length * 8)); } catch (_) {}
    try { if (oPtr) ex.free_bytes(oPtr, Math.max(8, src.length * 4)); } catch (_) {}
  }
}
function fadeDelayWasm(ch, fadeWin, delay) {
  const ex = ashMainCoreState.ex;
  if (!ex || typeof ex.fade_delay_inplace !== "function") return false;
  let cPtr = 0, fPtr = 0;
  try {
    cPtr = ex.alloc_bytes(Math.max(8, ch.length * 4));
    new Float32Array(ex.memory.buffer, cPtr, ch.length).set(ch);
    fPtr = ex.alloc_bytes(Math.max(8, fadeWin.length * 8));
    new Float64Array(ex.memory.buffer, fPtr, fadeWin.length).set(fadeWin);
    if (!ex.fade_delay_inplace(cPtr, ch.length, fPtr, fadeWin.length, delay)) return false;
    ch.set(new Float32Array(ex.memory.buffer, cPtr, ch.length));
    return true;
  } catch (_) { return false; }
  finally {
    try { if (cPtr) ex.free_bytes(cPtr, Math.max(8, ch.length * 4)); } catch (_) {}
    try { if (fPtr) ex.free_bytes(fPtr, Math.max(8, fadeWin.length * 8)); } catch (_) {}
  }
}
// Kaiser lowpass design on the main instance (ash-core kaiser_lowpass;
// same shim as js/ash-worker.js firwinKaiserLowpassAsh).
function kaiserLowpassMainWasm(numTaps, cutoff, beta) {
  const ex = ashMainCoreState.ex;
  if (!ex || typeof ex.kaiser_lowpass !== "function") return null;
  let ptr = 0;
  try {
    ptr = ex.alloc_bytes(numTaps * 8);
    if (!ex.kaiser_lowpass(numTaps, cutoff, beta, ptr)) return null;
    return Float64Array.from(new Float64Array(ex.memory.buffer, ptr, numTaps));
  } catch (_) { return null; }
  finally { try { if (ptr) ex.free_bytes(ptr, numTaps * 8); } catch (_) {} }
}
// Butterworth SOS design on the main instance (ash-core butterworth_sos).
function designButterworthMainWasm(cutoff, fs, order, isHigh) {
  const ex = ashMainCoreState.ex;
  if (!ex || typeof ex.butterworth_sos !== "function") return null;
  const maxSec = Math.ceil(Math.max(1, Math.round(order)) / 2) + 1;
  const bytes = maxSec * 5 * 8;
  let ptr = 0;
  try {
    ptr = ex.alloc_bytes(bytes);
    const n = ex.butterworth_sos(cutoff, fs, order, isHigh ? 1 : 0, ptr);
    if (!(n > 0)) return null;
    const flat = new Float64Array(ex.memory.buffer, ptr, n * 5);
    const out = [];
    for (let i = 0; i < n; i++) out.push({ b0: flat[i * 5], b1: flat[i * 5 + 1], b2: flat[i * 5 + 2], a1: flat[i * 5 + 3], a2: flat[i * 5 + 4] });
    return out;
  } catch (_) { return null; }
  finally { try { if (ptr) ex.free_bytes(ptr, bytes); } catch (_) {} }
}
// NPY decode on the main instance (ash-core npy_info/npy_decode; replaces
// js/ash-toolset.js parseNpyArrayBuffer). Async (awaits the core), same
// {descr, shape, values} contract and error messages.
async function parseNpyMainWasm(arrayBuffer) {
  const ex = await initAshMainCore();
  if (!ex || typeof ex.npy_info !== "function" || typeof ex.npy_decode !== "function") {
    throw new Error("ash-core unavailable for NPY decode");
  }
  const bytes = new Uint8Array(arrayBuffer);
  let inPtr = 0, metaPtr = 0, descrPtr = 0, outPtr = 0, outBytes = 0;
  try {
    inPtr = ex.alloc_bytes(Math.max(16, bytes.byteLength));
    new Uint8Array(ex.memory.buffer, inPtr, bytes.byteLength).set(bytes);
    metaPtr = ex.alloc_bytes(16 * 8);
    descrPtr = ex.alloc_bytes(32);
    const rc = ex.npy_info(inPtr, bytes.byteLength, metaPtr, descrPtr, 32);
    const meta = new Float64Array(ex.memory.buffer, metaPtr, 16);
    const descrLen = Math.min(32, meta[5] | 0);
    const descr = new TextDecoder("latin1").decode(new Uint8Array(ex.memory.buffer, descrPtr, descrLen));
    if (rc === 1) throw new Error("Invalid NPY file header.");
    if (rc === 2) throw new Error("Unsupported NPY header format.");
    if (rc === 4) throw new Error("Invalid NPY data length.");
    const [, dataOffset, dtypeCode, nElems, nDims] = meta;
    if (rc !== 0) throw new Error(`Unsupported NPY dtype: ${descr}`);
    const shape = Array.from({ length: nDims | 0 }, (_, i) => meta[6 + i]);
    outBytes = Math.max(8, nElems * (dtypeCode === 1 ? 8 : 4));
    outPtr = ex.alloc_bytes(outBytes);
    if (!ex.npy_decode(inPtr, bytes.byteLength, dataOffset, dtypeCode === 1 ? 8 : 4, outPtr, nElems)) {
      throw new Error("Invalid NPY data length.");
    }
    const values = dtypeCode === 1
      ? Float64Array.from(new Float64Array(ex.memory.buffer, outPtr, nElems))
      : Float32Array.from(new Float32Array(ex.memory.buffer, outPtr, nElems));
    return { descr, shape, values };
  } finally {
    try { if (inPtr) ex.free_bytes(inPtr, Math.max(16, bytes.byteLength)); } catch (_) {}
    try { if (metaPtr) ex.free_bytes(metaPtr, 128); } catch (_) {}
    try { if (descrPtr) ex.free_bytes(descrPtr, 32); } catch (_) {}
    try { if (outPtr) ex.free_bytes(outPtr, outBytes); } catch (_) {}
  }
}
async function parseNpyArrayBuffer(arrayBuffer) {
  return parseNpyMainWasm(arrayBuffer);
}
// SOFA decode on the main instance (ash-core sofa_info/sofa_decode_*,
// hdf5-pure; replaces the h5wasm CDN parser in js/ash-toolset.js).
// Returns raw datasets + SourcePosition Type/Units; normalization stays
// in ash-toolset.js (sofaNormaliseSourcePositionsAsh).
async function parseSofaMainWasm(arrayBuffer, fileName = "file.sofa") {
  const ex = await initAshMainCore();
  if (!ex || typeof ex.sofa_info !== "function" || typeof ex.sofa_decode_f32 !== "function") {
    throw new Error("ash-core unavailable for SOFA decode");
  }
  const bytes = new Uint8Array(arrayBuffer);
  let inPtr = 0, metaPtr = 0, strsPtr = 0, outPtr = 0, outBytes = 0;
  const free = (ptr, n) => { try { if (ptr) ex.free_bytes(ptr, n); } catch (_) {} };
  try {
    inPtr = ex.alloc_bytes(Math.max(16, bytes.byteLength));
    new Uint8Array(ex.memory.buffer, inPtr, bytes.byteLength).set(bytes);
    metaPtr = ex.alloc_bytes(16 * 8);
    strsPtr = ex.alloc_bytes(128);
    const rc = ex.sofa_info(inPtr, bytes.byteLength, metaPtr, strsPtr, 128);
    if (rc === 2) throw new Error("Missing Data.IR dataset in SOFA file.");
    if (rc !== 0) throw new Error("Failed to parse SOFA file (HDF5).");
    const meta = new Float64Array(ex.memory.buffer, metaPtr, 16);
    const M = meta[0] | 0, R = meta[1] | 0, N = meta[2] | 0;
    const fs = meta[3] || 48000;
    const posElems = meta[4] | 0, delayElems = meta[5] | 0;
    const delayNDims = meta[6] | 0;
    const delayShape = Array.from({ length: delayNDims }, (_, i) => meta[7 + i] | 0);
    const hasPos = meta[12] !== 0, hasDelay = meta[13] !== 0;
    const strsUsed = Math.min(128, meta[11] | 0);
    const strs = new TextDecoder("utf-8", { fatal: false })
      .decode(new Uint8Array(ex.memory.buffer, strsPtr, strsUsed)).split("\0");
    const posType = (strs[0] || "").toLowerCase();
    const posUnits = (strs[1] || "").toLowerCase();

    const irElems = M * R * N;
    outBytes = Math.max(16, irElems * 4);
    outPtr = ex.alloc_bytes(outBytes);
    if (!ex.sofa_decode_f32(inPtr, bytes.byteLength, 0, outPtr, irElems)) {
      throw new Error("Failed to read Data.IR dataset from SOFA file.");
    }
    const irFlat = Float32Array.from(new Float32Array(ex.memory.buffer, outPtr, irElems));

    let sourcePositions = null;
    if (hasPos && posElems > 0) {
      free(outPtr, outBytes); outPtr = 0;
      outBytes = Math.max(16, posElems * 8);
      outPtr = ex.alloc_bytes(outBytes);
      if (!ex.sofa_decode_f64(inPtr, bytes.byteLength, 1, outPtr, posElems)) {
        throw new Error("Failed to read SourcePosition dataset from SOFA file.");
      }
      sourcePositions = Float64Array.from(new Float64Array(ex.memory.buffer, outPtr, posElems));
    }
    let delays = null;
    if (hasDelay && delayElems > 0) {
      free(outPtr, outBytes); outPtr = 0;
      outBytes = Math.max(16, delayElems * 8);
      outPtr = ex.alloc_bytes(outBytes);
      if (!ex.sofa_decode_f64(inPtr, bytes.byteLength, 2, outPtr, delayElems)) {
        throw new Error("Failed to read Data.Delay dataset from SOFA file.");
      }
      delays = Float64Array.from(new Float64Array(ex.memory.buffer, outPtr, delayElems));
    }
    return {
      name: fileName, fs, nMeasurements: M, nReceivers: R, irLen: N, irFlat,
      sourcePositions, delays, delayShape: hasDelay ? delayShape : null,
      posType: posType || "spherical", posUnits: posUnits || "degree"
    };
  } finally {
    free(inPtr, Math.max(16, bytes.byteLength));
    free(metaPtr, 128);
    free(strsPtr, 128);
    free(outPtr, outBytes);
  }
}
function prepareIrMainWasm(mappedChs, fs, irParams) {
  const ex = ashMainCoreState.ex;
  if (!ex || typeof ex.prepare_ir !== "function" || !mappedChs || !mappedChs.length) return null;
  const nch = mappedChs.length, len = mappedChs[0].length;
  if (!len) return null;
  const totalBytes = nch * len * 4;
  let inPtr = 0, outPtr = 0, metaPtr = 0;
  try {
    inPtr = ex.alloc_bytes(totalBytes);
    outPtr = ex.alloc_bytes(totalBytes);
    metaPtr = ex.alloc_bytes((2 + 2 * nch) * 8);
    for (let c = 0; c < nch; c++) {
      new Float32Array(ex.memory.buffer, inPtr + c * len * 4, len).set(mappedChs[c].subarray(0, len));
    }
    const frames = ex.prepare_ir(
      inPtr, nch, len, fs,
      irParams?.dc ? 1 : 0,
      irParams?.co != null ? Number(irParams.co) : 0,
      irParams?.dt != null ? Number(irParams.dt) : 100,
      irParams?.tr != null ? Number(irParams.tr) : 100,
      outPtr, metaPtr
    );
    if (!(frames > 0)) return null;
    const mem = ex.memory.buffer;
    const channels = [];
    for (let c = 0; c < nch; c++) channels.push(Float32Array.from(new Float32Array(mem, outPtr + c * frames * 4, frames)));
    const meta = new Float64Array(mem, metaPtr, 2 + 2 * nch);
    return {
      channels,
      leadingSilenceFrames: meta[0],
      startFrame: meta[1],
      initialGains: Float64Array.from(meta.subarray(2, 2 + nch)),
      finalGains: Float64Array.from(meta.subarray(2 + nch, 2 + 2 * nch))
    };
  } catch (_) {
    return null;
  } finally {
    if (inPtr) { try { ex.free_bytes(inPtr, totalBytes); } catch (_) {} }
    if (outPtr) { try { ex.free_bytes(outPtr, totalBytes); } catch (_) {} }
    if (metaPtr) { try { ex.free_bytes(metaPtr, (2 + 2 * nch) * 8); } catch (_) {} }
  }
}
function analyzeBrirMainWasm(rawChs, fs, channelOrder, timeWindow, irParams, freqGridArr) {
  const ex = ashMainCoreState.ex;
  if (!ex || typeof ex.analyze_spectra_windowed !== "function" || typeof ex.brir_telemetry !== "function") return null;
  if (!rawChs || rawChs.length < 4 || !freqGridArr || !freqGridArr.length) return null;
  const gn = freqGridArr.length;
  const len = rawChs[0].length;
  const idxLR = channelOrder === "LL_LR_RL_RR" ? 1 : 2;
  const idxRL = channelOrder === "LL_LR_RL_RR" ? 2 : 1;
  const mapIndices = [0, idxLR, idxRL, 3];
  const mappedRaw = mapIndices.map((i) => rawChs[i]);
  let srcChs = mappedRaw;
  if (irParams) {
    const prep = prepareIrMainWasm(mappedRaw, fs, irParams);
    if (!prep) return null;
    srcChs = prep.channels;
  }
  const srcLen = srcChs[0].length;
  let nFft = 65536;
  while (nFft < Math.max(2 * len, 65536)) nFft <<= 1;
  const mode = timeWindow === "full" ? 0 : timeWindow === "20ms" ? 1 : 2;
  const allocs = [];
  const stage = (arr) => {
    const ptr = ex.alloc_bytes(arr.length * 4);
    allocs.push({ ptr, bytes: arr.length * 4 });
    return ptr;
  };
  try {
    const srcPtrs = srcChs.map(stage);
    const rawPtrs = rawChs.map(stage);
    const gridPtr = ex.alloc_bytes(gn * 8); allocs.push({ ptr: gridPtr, bytes: gn * 8 });
    const outPtr = ex.alloc_bytes(12 * gn * 4); allocs.push({ ptr: outPtr, bytes: 12 * gn * 4 });
    const magPtr = ex.alloc_bytes(4 * gn * 4); allocs.push({ ptr: magPtr, bytes: 4 * gn * 4 });
    const telemPtr = ex.alloc_bytes(80); allocs.push({ ptr: telemPtr, bytes: 80 });
    for (let c = 0; c < 4; c++) new Float32Array(ex.memory.buffer, srcPtrs[c], srcChs[c].length).set(srcChs[c]);
    for (let c = 0; c < 4; c++) new Float32Array(ex.memory.buffer, rawPtrs[c], rawChs[c].length).set(rawChs[c]);
    new Float64Array(ex.memory.buffer, gridPtr, gn).set(freqGridArr);
    ex.analyze_spectra_windowed(srcPtrs[0], srcPtrs[1], srcPtrs[2], srcPtrs[3], srcLen, nFft, fs, gridPtr, gn, mode, outPtr);
    for (let c = 0; c < 4; c++) {
      new Float32Array(ex.memory.buffer, magPtr + c * gn * 4, gn).set(
        new Float32Array(ex.memory.buffer, outPtr + (c * 3 + 2) * gn * 4, gn));
    }
    ex.brir_telemetry(rawPtrs[0], rawPtrs[1], rawPtrs[2], rawPtrs[3], len, fs, 0, 3, magPtr, gridPtr, gn, telemPtr);
    const mem = ex.memory.buffer;
    const spectraList = [];
    for (let c = 0; c < 4; c++) {
      const base = outPtr + c * 3 * gn * 4;
      spectraList.push({
        re: Float64Array.from(new Float32Array(mem, base, gn)),
        im: Float64Array.from(new Float32Array(mem, base + gn * 4, gn)),
        magSq: Float64Array.from(new Float32Array(mem, base + 2 * gn * 4, gn))
      });
    }
    const t = new Float64Array(mem, telemPtr, 10);
    const e = [t[6], t[7], t[8], t[9]];
    return {
      spectraByKey: { LL: spectraList[0], LR: spectraList[1], RL: spectraList[2], RR: spectraList[3] },
      spectraList,
      telemetry: {
        itdMs: t[0], ild1kDb: t[1], c50L: t[2], c50R: t[3], gain1kDb: t[4],
        binRes: fs / nFft, rt60Ms: t[5]
      },
      nFft,
      preparedFromPreset: Boolean(irParams),
      outerGreater: (e[0] + e[3]) >= (e[1] + e[2])
    };
  } catch (_) {
    return null;
  } finally {
    for (const a of allocs) { try { ex.free_bytes(a.ptr, a.bytes); } catch (_) {} }
  }
}

// Worker-count budget: leave one core for the main thread and cap at 6.
// Each worker costs a JS heap plus a WASM instance whose linear memory
// only grows to its session high-water mark, so peak process footprint
// scales with the cap (measured: cap 6 synth time within noise of cap 8
// at typical grid sizes). Prewarm spawns only 2; sessions top up on
// demand, and the pool is terminated after 3 s idle (see
// scheduleAshPoolTeardown).
function ashWorkerTargetCount() {
  return Math.max(1, Math.min(6, (navigator.hardwareConcurrency || 2) - 1));
}
let ashPoolIdleTimer = null;
function cancelAshPoolTeardown() {
  if (ashPoolIdleTimer) { clearTimeout(ashPoolIdleTimer); ashPoolIdleTimer = null; }
}
function terminateAshWorkerPool() {
  cancelAshPoolTeardown();
  ashPrewarmed = false;
  const recs = ashWorkerPool.recs;
  ashWorkerPool.recs = null;
  if (!recs) return;
  for (const rec of recs) {
    rec.failed = true;
    for (const p of rec.pending.values()) { try { p.reject(new Error("ASH worker pool terminated (idle)")); } catch (_) {} }
    rec.pending.clear();
    try { rec.w.terminate(); } catch (_) {}
  }
}
function scheduleAshPoolTeardown() {
  cancelAshPoolTeardown();
  // Short 3 s linger: worker WASM arenas only grow, so holding the pool
  // resident costs hundreds of MB of process footprint. Cold respawn is
  // now disk-instant (Cache Storage / service worker) and session spawn
  // overlaps listener staging, so back-to-back generations stay fast.
  ashPoolIdleTimer = setTimeout(() => {
    ashPoolIdleTimer = null;
    // A live session owns the pool — retry later instead of killing it.
    if ((ashWorkerPool.activeSessions || 0) > 0) { scheduleAshPoolTeardown(); return; }
    terminateAshWorkerPool();
  }, 3000);
}
function spawnAshWorker() {
  const url = `js/ash-worker.js${ASH_WORKER_SCRIPT_VERSION ? `?v=${ASH_WORKER_SCRIPT_VERSION}` : ""}`;
  const w = new Worker(url);
  const rec = { w, failed: false, pending: new Map() };
  const rejectAll = (err) => {
    rec.failed = true;
    for (const p of rec.pending.values()) p.reject(err);
    rec.pending.clear();
    try { w.terminate(); } catch (_) {}
  };
  w.onmessage = (e) => {
    const d = e.data || {};
    const p = rec.pending.get(d.id);
    if (d.progress) {
      // Coalesce progress DOM writes on the main thread (max ~20/s/worker).
      const now = performance.now();
      if (d.frac < 1 && now - (rec.lastProgressAt || 0) < 50) return;
      rec.lastProgressAt = now;
      if (p && p.onProgress) { try { p.onProgress(d.frac, d.label); } catch (_) {} }
      return;
    }
    if (!p) return;
    rec.pending.delete(d.id);
    if (d.ok) p.resolve(d);
    else p.reject(new Error(d.error || "ASH worker task failed"));
  };
  w.onerror = (e) => rejectAll(new Error((e && e.message) || "ASH worker error"));
  w.onmessageerror = () => rejectAll(new Error("ASH worker message error"));
  if (ashMainCoreState.mod) {
    try { w.postMessage({ type: "initWasmModule", module: ashMainCoreState.mod }); } catch (_) {}
  } else if (ashMainCoreState.ready) {
    ashMainCoreState.ready.then(() => {
      if (!rec.failed && ashMainCoreState.mod) {
        try { w.postMessage({ type: "initWasmModule", module: ashMainCoreState.mod }); } catch (_) {}
      }
    }).catch(() => {});
  }
  return rec;
}
function ensureAshWorkerRecords(limit) {
  cancelAshPoolTeardown();
  const target = Math.min(limit || ashWorkerTargetCount(), ashWorkerTargetCount());
  if (ashWorkerPool.recs) {
    const alive = ashWorkerPool.recs.filter((r) => !r.failed);
    if (alive.length) {
      ashWorkerPool.recs = alive;
      while (ashWorkerPool.recs.length < target) ashWorkerPool.recs.push(spawnAshWorker());
      return ashWorkerPool.recs;
    }
    ashWorkerPool.recs = null;
  }
  const recs = [];
  for (let i = 0; i < target; i++) recs.push(spawnAshWorker());
  ashWorkerPool.recs = recs;
  return recs;
}

function ashWorkerCall(rec, msg, onProgress, transfer) {
  return new Promise((resolve, reject) => {
    if (rec.failed) {
      reject(new Error("ASH worker unavailable"));
      return;
    }
    const id = ashWorkerPool.nextId++;
    // Safety net only (legit tasks are far shorter): a silently-dead worker
    // must reject so the caller falls back to the main thread instead of
    // hanging generation forever.
    const timer = setTimeout(() => {
      if (rec.pending.delete(id)) reject(new Error("ASH worker task timed out"));
    }, 600000);
    rec.pending.set(id, {
      onProgress,
      resolve: (v) => { clearTimeout(timer); resolve(v); },
      reject: (e) => { clearTimeout(timer); reject(e); }
    });
    try {
      rec.w.postMessage({ id, ...msg }, transfer || []);
    } catch (err) {
      rec.pending.delete(id);
      clearTimeout(timer);
      reject(err);
    }
  });
}

// Workers hold one session's grid/room/EQ state, so concurrent sessions (a
// synthesis and js/upmix71.js's background HRTF grid build) must never share one:
// take idle workers and spawn the rest.
function claimAshWorkers(maxWorkers) {
  const count = Math.min(maxWorkers || ashWorkerTargetCount(), ashWorkerTargetCount());
  const pool = ensureAshWorkerRecords(count);
  const recs = pool.filter((r) => !r.claimed).slice(0, count);
  while (recs.length < count) {
    const rec = spawnAshWorker();
    pool.push(rec);
    recs.push(rec);
  }
  for (const rec of recs) rec.claimed = true;
  return recs;
}
function releaseAshWorkers(recs) {
  for (const rec of recs) {
    rec.claimed = false;
    const pool = ashWorkerPool.recs;
    if (!pool || pool.length <= ashWorkerTargetCount()) continue;
    // Spawned on top of the pool for an overlapping session.
    ashWorkerPool.recs = pool.filter((r) => r !== rec);
    rec.failed = true;
    try { rec.w.terminate(); } catch (_) {}
  }
}

function createAshWorkerSession(maxWorkers) {
  try {
    if (typeof Worker === "undefined") return null;
    // Main-thread ash-core initializes here (first synthesis; the boot gate
    // usually beat it to it) and is then retained for the page lifetime:
    // synchronous analyzer paths require a live instance.
    initAshMainCore();
    const recs = claimAshWorkers(maxWorkers);
    if (!recs.length) return null;
    ashWorkerPool.activeSessions = (ashWorkerPool.activeSessions || 0) + 1;
    const session = {
      recs,
      failed: false,
      released: false,
      rr: 0,
      // Stateless tasks (spectrum shaping, magnitudes, parametric fit)
      // round-robin across workers so concurrent independent calls
      // actually overlap; each worker instance is independent.
      statelessCall(msg, transfer) {
        const wi = (session.rr++) % session.recs.length;
        return ashWorkerCall(session.recs[wi], msg, undefined, transfer);
      },
      fail(err) {
        session.failed = true;
        session.release();
        if (err) console.warn("ASH worker session failed, using main thread:", err);
      },
      release() {
        if (session.released) return;
        session.released = true;
        ashWorkerPool.activeSessions = Math.max(0, (ashWorkerPool.activeSessions || 0) - 1);
        for (const rec of session.recs) {
          try { rec.w.postMessage({ id: 0, type: "reset" }); } catch (_) {}
        }
        releaseAshWorkers(session.recs);
        // The main-thread Instance is retained (see warmAshCoreModule):
        // synchronous analyzer/IR-prep paths require it live.
        // Return worker JS heaps + WASM linear memory after a short idle
        // window instead of holding the whole pool resident forever.
        scheduleAshPoolTeardown();
      },
      ownerOfElev(ei) {
        return ei % session.recs.length;
      },
      elevsForWorker(wi) {
        const out = [];
        for (let ei = 0; ei < ASH_GRID_ELEVS.length; ei++) if (session.ownerOfElev(ei) === wi) out.push(ei);
        return out;
      },
      broadcast(type, payload = {}, onProgress) {
        return Promise.all(session.recs.map((rec, wi) =>
          ashWorkerCall(rec, { type, ...payload }, onProgress ? (frac, label) => onProgress(wi, frac, label) : undefined)
        ));
      },
      runOwned(type, payload = {}, onProgress) {
        return Promise.all(session.recs.map((rec, wi) => {
          const elevIndices = session.elevsForWorker(wi);
          if (!elevIndices.length) return Promise.resolve(null);
          return ashWorkerCall(rec, { type, elevIndices, ...payload }, onProgress ? (frac, label) => onProgress(wi, frac, label) : undefined);
        }));
      },
      // Two-phase SOFA upload for memory: workers first receive only the
      // (small) source positions and report which measurements their
      // elevations actually need; each worker then receives just that IR
      // subset. Broadcasting the full IR to every worker pinned several
      // hundred MB at peak (esp. long-IR user SOFAs).
      async initSofa(sofa, opts) {
        try {
          await session.broadcast("initSofaPositions", {
            dirFixUi: opts.dirFixUi,
            sofa: {
              fs: sofa.fs,
              nMeasurements: sofa.nMeasurements,
              nReceivers: sofa.nReceivers,
              irLen: sofa.irLen,
              sourcePositions: sofa.sourcePositions
            }
          });
        } catch (err) {
          // Stale cached worker script (e.g. a service worker serving an
          // older js/ash-worker.js): fall back to the legacy full-upload init that
          // those workers understand, instead of failing the session.
          if (!/Unknown ASH worker task/.test(String((err && err.message) || err))) throw err;
          await session.broadcast("initSofa", {
            dirFixUi: opts.dirFixUi,
            sofa: {
              fs: sofa.fs,
              nMeasurements: sofa.nMeasurements,
              nReceivers: sofa.nReceivers,
              irLen: sofa.irLen,
              irFlat: sofa.irFlat,
              sourcePositions: sofa.sourcePositions
            }
          });
          return;
        }
        const nearestResults = await Promise.all(session.recs.map((rec, wi) => {
          const elevIndices = session.elevsForWorker(wi);
          if (!elevIndices.length) return Promise.resolve(null);
          return ashWorkerCall(rec, { type: "sofaNearestRows", elevIndices });
        }));
        await Promise.all(session.recs.map((rec, wi) => {
          const res = nearestResults[wi];
          if (!res || !res.nearestAll) return Promise.resolve(null);
          const uniq = [...new Set(res.nearestAll)].sort((a, b) => a - b);
          const remap = Int32Array.from(uniq);
          const subset = new Float32Array(uniq.length * sofa.nReceivers * sofa.irLen);
          uniq.forEach((gidx, li) => {
            for (let c = 0; c < sofa.nReceivers; c++) {
              const recIdx = Math.min(c, sofa.nReceivers - 1);
              const base = (gidx * sofa.nReceivers + recIdx) * sofa.irLen;
              subset.set(sofa.irFlat.subarray(base, base + sofa.irLen), (li * sofa.nReceivers + c) * sofa.irLen);
            }
          });
          return ashWorkerCall(rec, { type: "setSofaIrSubset", irFlat: subset, remap }, undefined, [subset.buffer, remap.buffer]);
        }));
      },
      async buildRows(onProgress, wantFlat = true) {
        const fracs = new Array(session.recs.length).fill(0);
        const weights = session.recs.map((_, wi) => session.elevsForWorker(wi).length);
        const total = ASH_GRID_ELEVS.length;
        const results = await session.runOwned("buildRows", { wantFlat }, (wi, frac, label) => {
          fracs[wi] = frac || 0;
          if (onProgress) {
            const done = fracs.reduce((acc, f, i) => acc + f * weights[i], 0);
            onProgress(done / total, label);
          }
        });
        const segments = [];
        const nearestByEi = new Map();
        results.forEach((res, wi) => {
          if (!res) return;
          const eis = session.elevsForWorker(wi);
          eis.forEach((ei, k) => {
            if (res.flat) {
              const per = ASH_GRID_AZIMS.length * 2 * ASH_TOTAL_SAMPLES_HRIR;
              segments.push({ ei, flat: res.flat.subarray(k * per, (k + 1) * per) });
            }
            nearestByEi.set(ei, res.nearestAll.subarray(k * ASH_GRID_AZIMS.length, (k + 1) * ASH_GRID_AZIMS.length));
          });
        });
        return { segments, nearestByEi };
      },
      async collectRows() {
        const results = await session.runOwned("collectRows");
        const segments = [];
        results.forEach((res) => {
          if (!res) return;
          res.eis.forEach((ei, k) => {
            const per = ASH_GRID_AZIMS.length * 2 * ASH_TOTAL_SAMPLES_HRIR;
            segments.push({ ei, flat: res.flat.subarray(k * per, (k + 1) * per) });
          });
        });
        return segments;
      },
      async dfEqRows(onProgress) {
        const fracs = new Array(session.recs.length).fill(0);
        const weights = session.recs.map((_, wi) => session.elevsForWorker(wi).length);
        const results = await session.runOwned("dfEqRows", {}, (wi, frac, label) => {
          fracs[wi] = frac || 0;
          if (onProgress) {
            const done = fracs.reduce((acc, f, i) => acc + f * weights[i], 0);
            onProgress(done / ASH_GRID_ELEVS.length, label);
          }
        });
        const elevResults = new Array(ASH_GRID_ELEVS.length);
        for (const res of results) {
          if (!res) continue;
          for (const item of res.avgs) elevResults[item.ei] = item.avg;
        }
        return elevResults;
      },
      applyFir256(fir256) {
        return session.broadcast("applyFir256", { fir256 });
      },
      applyLfSuppression(params) {
        return session.broadcast("applyLfSuppression", params);
      },
      roundRows() {
        return session.broadcast("roundRows");
      },
      // Whole js/ash-toolset.js spectrum-shaping stages in the ash-core (prepare +
      // reflective Gaussian + finish in one worker task — no main-thread
      // halves). Stateless: dispatched round-robin is unnecessary here
      // because callers sequence dependent stages; independent shaping
      // calls should be issued concurrently by the caller.
      async smoothGaussianOctave(halfMag, fraction) {
        const n = halfMag.length;
        if (n <= 1) return Float64Array.from(halfMag);
        const ex = ashMainCoreState.ex;
        if (ex && typeof ex.smooth_gaussian_octave === "function") {
          const dPtr = ex.alloc_bytes(n * 8);
          const oPtr = ex.alloc_bytes(n * 4);
          try {
            new Float64Array(ex.memory.buffer, dPtr, n).set(halfMag);
            ex.smooth_gaussian_octave(dPtr, n, fraction, oPtr);
            return Float64Array.from(new Float32Array(ex.memory.buffer, oPtr, n));
          } finally {
            try { ex.free_bytes(dPtr, n * 8); } catch (_) {}
            try { ex.free_bytes(oPtr, n * 4); } catch (_) {}
          }
        }
        const copy = Float64Array.from(halfMag);
        const res = await session.statelessCall({ type: "smoothGaussianOctave", fraction, halfMag: copy }, [copy.buffer]);
        if (!res || !res.smoothed || res.smoothed.length !== n) throw new Error("smoothGaussianOctave: bad result");
        return res.smoothed;
      },
      async levelSpectrumEnds(halfMag, lowFreq, highFreq, nFft, fs, smoothWin = 1) {
        const n = halfMag.length;
        if (!n) return new Float64Array(0);
        const ex = ashMainCoreState.ex;
        if (ex && typeof ex.level_spectrum_ends === "function") {
          const dPtr = ex.alloc_bytes(n * 8);
          const oPtr = ex.alloc_bytes(n * 4);
          try {
            new Float64Array(ex.memory.buffer, dPtr, n).set(halfMag);
            ex.level_spectrum_ends(dPtr, n, lowFreq, highFreq, nFft, fs, smoothWin, oPtr);
            return Float64Array.from(new Float32Array(ex.memory.buffer, oPtr, n));
          } finally {
            try { ex.free_bytes(dPtr, n * 8); } catch (_) {}
            try { ex.free_bytes(oPtr, n * 4); } catch (_) {}
          }
        }
        const copy = Float64Array.from(halfMag);
        const res = await session.statelessCall({ type: "levelSpectrumEnds", lowFreq, highFreq, nFft, fs, smoothWin, halfMag: copy }, [copy.buffer]);
        if (!res || !res.leveled || res.leveled.length !== n) throw new Error("levelSpectrumEnds: bad result");
        return res.leveled;
      },
      async buildMinPhaseFilter(halfMag, nFft, truncateLen, mode = "enhanced") {
        const ex = ashMainCoreState.ex;
        if (ex && typeof ex.build_min_phase_filter === "function") {
          const n = halfMag.length;
          const dPtr = ex.alloc_bytes(n * 8);
          const oPtr = ex.alloc_bytes(truncateLen * 4);
          try {
            new Float64Array(ex.memory.buffer, dPtr, n).set(halfMag);
            ex.build_min_phase_filter(dPtr, n, nFft, truncateLen, mode === "simple" ? 1 : 0, oPtr, truncateLen);
            return Float64Array.from(new Float32Array(ex.memory.buffer, oPtr, truncateLen));
          } finally {
            try { ex.free_bytes(dPtr, n * 8); } catch (_) {}
            try { ex.free_bytes(oPtr, truncateLen * 4); } catch (_) {}
          }
        }
        const copy = Float64Array.from(halfMag);
        const res = await session.statelessCall({ type: "buildMinPhaseFilter", nFft, truncateLen, mode, halfMag: copy }, [copy.buffer]);
        if (!res || !res.filter || res.filter.length !== truncateLen) throw new Error("buildMinPhaseFilter: bad result");
        return res.filter;
      },
      async rfftMagnitude(data, nFft) {
        const ex = ashMainCoreState.ex;
        if (ex && typeof ex.rfft_magnitude === "function") {
          const n = data.length, outN = (nFft >> 1) + 1;
          const dPtr = ex.alloc_bytes(n * 4);
          const oPtr = ex.alloc_bytes(outN * 4);
          try {
            new Float32Array(ex.memory.buffer, dPtr, n).set(data);
            ex.rfft_magnitude(dPtr, n, nFft, oPtr);
            return Float64Array.from(new Float32Array(ex.memory.buffer, oPtr, outN));
          } finally {
            try { ex.free_bytes(dPtr, n * 4); } catch (_) {}
            try { ex.free_bytes(oPtr, outN * 4); } catch (_) {}
          }
        }
        const copy = Float64Array.from(data);
        const res = await session.statelessCall({ type: "rfftMagnitude", nFft, data: copy }, [copy.buffer]);
        if (!res || !res.magnitude || res.magnitude.length !== (nFft >> 1) + 1) throw new Error("rfftMagnitude: bad result");
        return res.magnitude;
      },
      async buildParametricEq(halfMagInv, lowHz, highHz) {
        const copy = Float64Array.from(halfMagInv);
        const res = await session.statelessCall({ type: "buildParametricEq", lowHz, highHz, halfMagInv: copy }, [copy.buffer]);
        if (!res || !res.impulse || res.impulse.length !== 8192 || !isFinite(res.cost)) throw new Error("buildParametricEq: bad result");
        return res.impulse;
      },
      // js/ash-toolset.js normalize_brir_band: channel subsets across ALL workers
      // (partial dB sums), scalar applied to the caller's channels.
      async normalizeBrirBand(channels, fs, nfft, f0, f1, analysisSamples = 10000) {
        if (!channels || !channels.length) return 1.0;
        const segLenOf = (ch) => Math.min(analysisSamples, ch.length, nfft);
        const channelLen = Math.max(...channels.map(segLenOf));
        if (!(channelLen > 0)) return 1.0;
        const W = session.recs.length;
        const buckets = Array.from({ length: W }, () => []);
        channels.forEach((ch, ci) => buckets[ci % W].push(ch));
        const results = await Promise.all(buckets.map((bucket, wi) => {
          if (!bucket.length) return Promise.resolve(null);
          const packed = new Float32Array(bucket.length * channelLen);
          bucket.forEach((ch, bi) => packed.set(ch.subarray(0, segLenOf(ch)), bi * channelLen));
          return ashWorkerCall(session.recs[wi], {
            type: "normalizeBandDbSum", channels: packed, channelCount: bucket.length,
            channelLen, segmentLen: channelLen, nFft: nfft, fs, f0, f1,
          }, undefined, [packed.buffer]);
        }));
        let sumDb = 0, count = 0;
        for (const res of results) {
          if (!res) continue;
          sumDb += res.sumDb;
          count += res.count;
        }
        if (!count) return 1.0;
        const avgMag = Math.max(1e-12, Math.pow(10.0, sumDb / count / 20.0));
        for (const ch of channels) for (let i = 0; i < ch.length; i++) ch[i] /= avgMag;
        return avgMag;
      },
      // Sparse-CTF reference sums (js/ash-toolset.js adjustCtf): stage the reference
      // matrix once per worker, then partial dB sums over dir subsets in
      // parallel (combined in index order by the caller).
      setCtfRef(values, nCh, nSamp) {
        return session.broadcast("setCtfRef", { values, nCh, nSamp });
      },
      async ctfDbSumDirs(indices) {
        const all = Int32Array.from(indices);
        const W = session.recs.length;
        const chunk = Math.max(1, Math.ceil(all.length / W));
        const parts = [];
        for (let s = 0; s < all.length; s += chunk) parts.push(all.subarray(s, Math.min(all.length, s + chunk)));
        const results = await Promise.all(parts.map((part, pi) =>
          ashWorkerCall(session.recs[pi % W], { type: "ctfDbSumDirs", indices: part })
        ));
        const sumDb = new Float64Array(32769);
        let count = 0;
        for (const res of results) {
          if (!res || !res.sumDb || res.sumDb.length !== 32769) throw new Error("ctfDbSumDirs: bad partial");
          for (let b = 0; b < 32769; b++) sumDb[b] += res.sumDb[b];
          count += res.count || 0;
        }
        return { sumDb, count };
      },
      async analyzeBrir(params) {
        const res = await ashWorkerCall(session.recs[0], { type: "analyzeBrir", ...params });
        return {
          spectraByKey: { LL: res.spectraList[0], LR: res.spectraList[1], RL: res.spectraList[2], RR: res.spectraList[3] },
          spectraList: res.spectraList,
          telemetry: res.telemetry,
          nFft: res.nFft,
          preparedFromPreset: res.preparedFromPreset,
          outerGreater: res.outerGreater
        };
      },
      // Contiguous azimuth shard per worker: worker wi owns [az0, az1) of 0..72.
      // Guarantees each worker touches only 1-2 room sectors (4-7x less memory and
      // 4-7x less redundant room FFT/EQ prep) with exact 72/W azimuth balance.
      azRangeForWorker(wi) {
        const W = session.recs.length;
        const nAz = ASH_GRID_AZIMS.length;
        const az0 = Math.floor((wi * nAz) / W);
        const az1 = Math.floor(((wi + 1) * nAz) / W);
        return [az0, az1];
      },
      ownerOfAz(aIdx) {
        const W = session.recs.length;
        const nAz = ASH_GRID_AZIMS.length;
        return Math.min(W - 1, Math.floor(((aIdx + 1) * W - 1) / nAz));
      },
      setRoom(payload) {
        const nFft = payload.nFft;
        const W = session.recs.length;
        let customFlat = null;
        if (payload.customRoomChs && payload.customRoomChs.length) {
          customFlat = new Float32Array(4 * nFft);
          for (let c = 0; c < 4; c++) {
            const ch = payload.customRoomChs[c] || payload.customRoomChs[0];
            customFlat.set(ch.subarray(0, Math.min(ch.length, nFft)), c * nFft);
          }
        }
        // `replicate`: every worker gets every sector (elevation-partitioned
        // dfCalib touches all azimuths).
        if (payload.sectorChs && payload.sectorChs.length && !customFlat && !payload.replicate) {
          const nSec = payload.sectorChs.length;
          return Promise.all(session.recs.map((rec, wi) => {
            const [az0, az1] = session.azRangeForWorker(wi);
            const neededSet = new Set();
            for (let a = az0; a < az1; a++) neededSet.add(ashRoomSectorIdx(a * 5, nSec));
            const needed = [...neededSet].sort((x, y) => x - y);
            const slotMap = new Int32Array(nSec).fill(-1);
            const sectorFlat = new Float32Array(needed.length * 2 * nFft);
            needed.forEach((secId, slot) => {
              slotMap[secId] = slot;
              const pair = payload.sectorChs[secId];
              sectorFlat.set(pair[0].subarray(0, Math.min(pair[0].length, nFft)), (slot * 2) * nFft);
              sectorFlat.set(pair[1].subarray(0, Math.min(pair[1].length, nFft)), (slot * 2 + 1) * nFft);
            });
            return ashWorkerCall(rec, {
              type: "setRoom",
              sectorFlat, nSec, nSlots: needed.length, slotMap, customFlat: null,
              flAzDeg: payload.flAzDeg, frAzDeg: payload.frAzDeg, nFft
            }, undefined, [sectorFlat.buffer, slotMap.buffer]);
          }));
        }
        let sectorFlat = null, nSec = 0;
        if (payload.sectorChs && payload.sectorChs.length) {
          nSec = payload.sectorChs.length;
          sectorFlat = new Float32Array(nSec * 2 * nFft);
          for (let s = 0; s < nSec; s++) {
            const pair = payload.sectorChs[s];
            sectorFlat.set(pair[0].subarray(0, Math.min(pair[0].length, nFft)), (s * 2) * nFft);
            sectorFlat.set(pair[1].subarray(0, Math.min(pair[1].length, nFft)), (s * 2 + 1) * nFft);
          }
        }
        return session.broadcast("setRoom", {
          sectorFlat, nSec, customFlat,
          flAzDeg: payload.flAzDeg, frAzDeg: payload.frAzDeg, nFft
        });
      },
      setLf(payload) {
        let subFlat = null;
        if (payload.subActive && payload.subIr) {
          subFlat = payload.subIr; // [2][nFft], flat
        }
        return session.broadcast("setLf", {
          subFlat, hpSos: payload.hpSos, fbFiltering: payload.fbFiltering,
          invAvgB: payload.invAvgB, subActive: payload.subActive
        });
      },
      // Send each worker its own azimuth range (azRangeForWorker) of the
      // needed elevations. dfCalibMean, postPeak and capturePairs all route
      // by that range, so no worker needs the rest of the grid.
      async setGridShards(grid, neededEis) {
        const eis = [...new Set(neededEis)].sort((a, b) => a - b);
        const perAz = 2 * ASH_TOTAL_SAMPLES_HRIR;
        await Promise.all(session.recs.map((rec, wi) => {
          const [az0, az1] = session.azRangeForWorker(wi);
          if (az1 <= az0) return null;
          const perElev = (az1 - az0) * perAz;
          const flat = new Float32Array(eis.length * perElev);
          eis.forEach((ei, k) => {
            for (let az = az0; az < az1; az++) {
              const off = k * perElev + (az - az0) * perAz;
              flat.set(grid[ei][az].L, off);
              flat.set(grid[ei][az].R, off + ASH_TOTAL_SAMPLES_HRIR);
            }
          });
          return ashWorkerCall(rec, { type: "setGrid", flat, eis, az0 }, undefined, [flat.buffer]);
        }));
      },
      // Replicate needed grid rows (or full grid if neededElevs is omitted)
      // to every worker (fallback for elevation-partitioned dfCalib).
      async setGrid(grid, neededEis = null) {
        const perElev = ASH_GRID_AZIMS.length * 2 * ASH_TOTAL_SAMPLES_HRIR;
        if (Array.isArray(neededEis) && neededEis.length > 0 && neededEis.length < ASH_GRID_ELEVS.length) {
          const eis = [...new Set(neededEis)].sort((a, b) => a - b);
          const flat = new Float32Array(eis.length * perElev);
          const srcFlat = grid && grid._flat;
          for (let k = 0; k < eis.length; k++) {
            const ei = eis[k];
            if (srcFlat) {
              flat.set(srcFlat.subarray(ei * perElev, (ei + 1) * perElev), k * perElev);
            } else {
              let off = k * perElev;
              for (let az = 0; az < ASH_GRID_AZIMS.length; az++) {
                flat.set(grid[ei][az].L, off); off += ASH_TOTAL_SAMPLES_HRIR;
                flat.set(grid[ei][az].R, off); off += ASH_TOTAL_SAMPLES_HRIR;
              }
            }
          }
          await session.broadcast("setGrid", { flat, eis });
          return;
        }
        let flat = grid && grid._flat;
        if (!flat || flat.length !== ASH_GRID_ELEVS.length * perElev) {
          flat = new Float32Array(ASH_GRID_ELEVS.length * perElev);
          let k = 0;
          for (let ei = 0; ei < ASH_GRID_ELEVS.length; ei++) {
            for (let az = 0; az < ASH_GRID_AZIMS.length; az++) {
              flat.set(grid[ei][az].L, k); k += ASH_TOTAL_SAMPLES_HRIR;
              flat.set(grid[ei][az].R, k); k += ASH_TOTAL_SAMPLES_HRIR;
            }
          }
        }
        await session.broadcast("setGrid", { flat });
      },
      // DF average (dB per bin) over all directions of `elevDegs`: each worker
      // sums its own azimuths over every elevation.
      async dfCalibMean(elevDegs) {
        const eis = Int32Array.from(elevDegs, (e) => Math.trunc((e + 60) / 5));
        const parts = await Promise.all(session.recs.map((rec, wi) => {
          const [az0, az1] = session.azRangeForWorker(wi);
          return az1 > az0 ? ashWorkerCall(rec, { type: "dfCalibSum", eis, az0, az1 }) : null;
        }));
        const avg = new Float64Array(32769);
        let cnt = 0;
        for (const part of parts) {
          if (!part) continue;
          if (!part.sumDb || part.sumDb.length !== 32769) throw new Error("dfCalibSum: bad partial");
          for (let b = 0; b < 32769; b++) avg[b] += part.sumDb[b];
          cnt += part.count;
        }
        if (cnt !== elevDegs.length * ASH_GRID_AZIMS.length * 2) throw new Error("dfCalibSum: incomplete grid");
        for (let b = 0; b < 32769; b++) avg[b] /= cnt;
        return avg;
      },
      async dfCalib(elevDegs, onProgress) {
        const byWorker = session.recs.map(() => ({ elevDegs: [], gridEis: [] }));
        for (const elevDeg of elevDegs) {
          const ei = Math.trunc((elevDeg + 60) / 5);
          const bucket = byWorker[session.ownerOfElev(ei)];
          bucket.elevDegs.push(elevDeg);
          bucket.gridEis.push(ei);
        }
        const fracs = new Array(session.recs.length).fill(0);
        const results = await Promise.all(session.recs.map((rec, wi) => {
          const bucket = byWorker[wi];
          if (!bucket.elevDegs.length) return Promise.resolve(null);
          return ashWorkerCall(rec, { type: "dfCalib", elevDegs: bucket.elevDegs, gridEis: bucket.gridEis }, (frac, label) => {
            fracs[wi] = frac || 0;
            if (onProgress) {
              const done = fracs.reduce((acc, f, i) => acc + f * byWorker[i].elevDegs.length, 0);
              onProgress(done / Math.max(1, elevDegs.length), label);
            }
          });
        }));
        const byDeg = new Map();
        for (const res of results) {
          if (!res) continue;
          for (const item of res.avgs) byDeg.set(item.elevDeg, item.avg);
        }
        return elevDegs.map((d) => byDeg.get(d));
      },
      setEq(payload) {
        return session.broadcast("setEq", payload);
      },
      // Export peak over the post grid. Each worker holds its azimuths of the
      // grid (setGridShards/setGrid, queued before this), so only [ei, aIdx]
      // direction indices are sent.
      async postPeak(postGrid, onProgress) {
        const buckets = session.recs.map(() => []);
        let total = 0;
        for (const elevDeg of postGrid.elevs) {
          for (const azDeg of postGrid.azims) {
            const aIdx = Math.trunc(azDeg / 5);
            buckets[session.ownerOfAz(aIdx)].push(Math.trunc((elevDeg + 60) / 5), aIdx);
            total++;
          }
        }
        let done = 0;
        const peaks = await Promise.all(buckets.map(async (bucket, wi) => {
          if (!bucket.length) return 0;
          const res = await ashWorkerCall(session.recs[wi], { type: "postPeakGridDirs", dirs: Int32Array.from(bucket), count: bucket.length / 2 });
          done += bucket.length / 2;
          if (onProgress) onProgress(done / total, "Stage 6/6: Computing export peak over post grid...");
          return isFinite(res.peak) ? res.peak : 0;
        }));
        return Math.max(0, ...peaks);
      },
      // Capture pairs (js/ash-synthesis.js captureDirs): grid cells are resident
      // only on their azimuth-owner worker, so items MUST route accordingly
      // (round-robin would read zeroed rows). Returns null on any failure.
      async capturePairs(items, exportScale, exportFs, cropSamples) {
        try {
          const W = session.recs.length;
          const buckets = Array.from({ length: W }, () => []);
          items.forEach((item, idx) => {
            const wi = session.ownerOfAz(Math.trunc(((item.azDeg % 360) + 360) % 360 / 5));
            buckets[wi].push({ idx, item });
          });
          const results = await Promise.all(session.recs.map((rec, wi) => {
            const bucket = buckets[wi];
            if (!bucket.length) return Promise.resolve(null);
            return ashWorkerCall(rec, {
              type: "computePairBatch",
              items: bucket.map((x) => x.item),
              exportScale, exportFs, cropSamples,
            });
          }));
          for (let wi = 0; wi < W; wi++) {
            const res = results[wi];
            if (!buckets[wi].length) continue;
            if (!res || !Array.isArray(res.pairs) || res.pairs.length !== buckets[wi].length) return null;
            if (res.pairs.some((p) => !p || p.length !== 2 || !p[0] || !p[1])) return null;
          }
          const pairs = new Array(items.length);
          results.forEach((res, wi) => {
            if (res) buckets[wi].forEach((x, pi) => { pairs[x.idx] = res.pairs[pi]; });
          });
          return pairs.every((p) => p && p.length === 2) ? pairs : null;
        } catch (_) {
          return null;
        }
      }
    };
    return session;
  } catch (_) {
    return null;
  }
}

// Runs the analyzer's pure compute half in a worker and applies the result
// exactly as analyzeBrirSpectraAndTelemetry would. Throws when the session
// is unusable (ash-core is mandatory; no synchronous fallback).
async function applyWorkerBrirSpectra(session) {
  if (!session || session.failed || !state.brirLoaded || !state.brirRawChannels) throw new Error("ASH worker session unavailable for spectra analysis");
  const irParamsRaw = getEffeTuneIrStageParams();
  const data = await session.analyzeBrir({
    rawChs: state.brirRawChannels,
    fs: state.sampleRate,
    channelOrder: state.channelOrder,
    timeWindow: state.brirTimeWindow,
    irParams: irParamsRaw ? { dc: irParamsRaw.dc, co: irParamsRaw.co, dt: irParamsRaw.dt, tr: irParamsRaw.tr } : null,
    freqGrid
  });
  applyBrirSpectraData(data, state.sampleRate);
  return true;
}

// BS.1770 integrated LUFS in a worker (ash-core kernel; coefficients from
// the js/mushra-loudness-and-generation.js helper). Channel slices are transferred zero-copy after
// slicing. Throws on any failure (no synchronous fallback).
async function computeIntegratedLufsInWorker(channels, fs) {
  if (typeof Worker === "undefined") throw new Error("Web Worker unavailable for LUFS measurement");
  const recs = ensureAshWorkerRecords(1);
  if (!recs || !recs.length) throw new Error("ASH worker pool unavailable for LUFS measurement");
  const slices = channels.map((ch) => ch.slice());
  try {
    const res = await ashWorkerCall(recs[0], { type: "lufs", fs, channels: slices }, undefined, slices.map((a) => a.buffer));
    if (!res || typeof res.lufs !== "number") throw new Error("LUFS measurement failed in worker");
    return res.lufs;
  } finally {
    scheduleAshPoolTeardown();
  }
}

// [elev][azim] {L,R} views over one flat buffer (kept as grid._flat).
function ashGridFromFlat(flat) {
  const n = ASH_TOTAL_SAMPLES_HRIR;
  const grid = ASH_GRID_ELEVS.map((_, ei) => ASH_GRID_AZIMS.map((__, a) => {
    const base = (ei * ASH_GRID_AZIMS.length + a) * 2 * n;
    return { L: flat.subarray(base, base + n), R: flat.subarray(base + n, base + 2 * n) };
  }));
  grid._flat = flat;
  return grid;
}

// Worker-backed equivalent of buildAshHrirGridDataset's stages. The
// main-thread-only steps (elevation averaging, min-phase FIR design, sparse
// CTF adjustment, CTF magnitudes) are replicated here in the same order.
async function buildAshHrirGridDatasetWorker(src, opts, session) {
  const dfNf = 65536, dfHalf = (dfNf >> 1) + 1;
  const assembleGrid = (segments) => {
    const perElev = ASH_GRID_AZIMS.length * 2 * ASH_TOTAL_SAMPLES_HRIR;
    const flat = new Float32Array(ASH_GRID_ELEVS.length * perElev);
    for (const seg of segments) flat.set(seg.flat, seg.ei * perElev);
    return ashGridFromFlat(flat);
  };

  if (opts.onProgress) await opts.onProgress(0, "Stage 1/6: starting workers & loading HRIR dataset...");
  await session.initSofa(src, opts);
  const built = await session.buildRows((frac, label) => {
    if (opts.onProgress) return opts.onProgress(frac, label);
  }, Boolean(opts.preprocessed));
  const nearestIndices = [];
  for (let ei = 0; ei < ASH_GRID_ELEVS.length; ei++) {
    const rowNearest = built.nearestByEi.get(ei);
    for (let a = 0; a < ASH_GRID_AZIMS.length; a++) nearestIndices.push(rowNearest[a]);
  }

  if (opts.preprocessed) {
    return { grid: assembleGrid(built.segments), positions: src.sourcePositions, nearestIndices, ctf: null };
  }

  if (opts.onProgress) await opts.onProgress(0.55, "Stage 2/6: HRIR diffuse-field EQ (raw SOFA workflow)...");
  const elevResults = await session.dfEqRows((frac, label) => {
    if (opts.onProgress) return opts.onProgress(0.55 + 0.2 * frac, label);
  });
  let numResults = 0;
  const avgDb = new Float64Array(dfHalf);
  for (const res of elevResults) {
    let s = 0;
    for (let b = 0; b < dfHalf; b++) s += Math.abs(res[b]);
    if (s > 0) { numResults++; for (let b = 0; b < dfHalf; b++) avgDb[b] += res[b]; }
  }
  if (numResults > 0) for (let b = 0; b < dfHalf; b++) avgDb[b] /= numResults;
  const avgMag = new Float64Array(dfHalf);
  for (let b = 0; b < dfHalf; b++) avgMag[b] = Math.pow(10.0, avgDb[b] / 20.0);

  const positions = src.sourcePositions;
  const roundedDirs = roundedDirectionsFromIndicesAsh(nearestIndices, positions);
  const uniqueRounded = new Set(roundedDirs.map(([az, el]) => `${az},${el}`));
  const uniqueElevations = new Set();
  for (let m = 0; m < src.nMeasurements; m++) uniqueElevations.add(Math.round((Number(positions[m * 3 + 1]) || 0) * 1000) / 1000);
  let adjMagSm = null;
  if (uniqueRounded.size < 16 || uniqueElevations.size === 1) {
    if (opts.onProgress) await opts.onProgress(0.78, "Stage 2/6: Sparse-direction CTF adjustment filter...");
    adjMagSm = await adjustCtfBasedOnDirectionsAsh(roundedDirs, opts.onProgress, session);
    for (let b = 0; b < dfHalf; b++) avgMag[b] *= adjMagSm[b];
  }

  const flattenedMag = await session.levelSpectrumEnds(avgMag, 120, 18500, dfNf, 44100, 0);
  // lvlMag (from flattened) and avgMagSm (from avgMag) are independent:
  // overlap them across workers via the stateless round-robin.
  const [lvlMag, avgMagSm] = await Promise.all([
    session.smoothGaussianOctave(flattenedMag, 12),
    session.smoothGaussianOctave(avgMag, 6),
  ]);
  const lvlMagSm = await session.smoothGaussianOctave(lvlMag, 6);
  const invMag = new Float64Array(dfHalf);
  for (let b = 0; b < dfHalf; b++) invMag[b] = Math.pow(10.0, (-20.0 * Math.log10(Math.max(lvlMagSm[b], 1e-12))) / 20.0);
  const dfFir = await session.buildMinPhaseFilter(invMag, dfNf, 1024, "enhanced");
  const fir256 = dfFir.slice(0, ASH_TOTAL_SAMPLES_HRIR);

  await session.applyFir256(fir256);
  if (opts.lfSuppression) {
    if (opts.onProgress) await opts.onProgress(0.88, "Stage 2/6: HRIR LF suppression (Butterworth HP)...");
    await session.applyLfSuppression({ cutoffHz: opts.suppCutoffHz, zeroPhase: opts.suppZeroPhase });
  }
  await session.roundRows();

  const grid = assembleGrid(await session.collectRows());

  const ctfMagDbOf = async (magHalf, truncLen) => {
    const fir = await session.buildMinPhaseFilter(magHalf, dfNf, truncLen, "enhanced");
    const mag = await session.rfftMagnitude(fir, dfNf);
    const db = new Float64Array(dfHalf);
    for (let b = 0; b < dfHalf; b++) db[b] = 20.0 * Math.log10(Math.max(mag[b], 1e-12));
    return db;
  };
  // The three CTF magnitude curves are independent — overlap them.
  const [plainDb, leDb, adjDb] = await Promise.all([
    ctfMagDbOf(avgMagSm, 4096),
    ctfMagDbOf(lvlMagSm, 4096),
    adjMagSm ? ctfMagDbOf(adjMagSm, 1024) : Promise.resolve(null),
  ]);
  const ctf = { plainDb, leDb, adjDb };
  return { grid, positions, nearestIndices, ctf };
}

// Prefetch the EQ-FIR / LF-sub / CTF-reference assets for the CURRENT
// selections into the IndexedDB/HTTP caches while the user is still
// choosing settings. Generation itself then stays pure compute: with the
// WASM stages finishing in tens of ms, an uncached fetch would otherwise
// leave every worker idle at the EQ/LF stage barrier.
function prefetchAshEqSub() {
  try {
    const gv = (id) => { const el = document.getElementById(id); return el ? el.value : undefined; };
    const on = (id) => { const el = document.getElementById(id); return !!(el && el.checked); };
    if (typeof fetchAshEqFir === "function") {
      if (gv("ashRoomTargetSelect") != null) fetchAshEqFir("room", gv("ashRoomTargetSelect")).catch(() => {});
      if (gv("ashDriverEarSelect") != null) fetchAshEqFir("pinna", gv("ashDriverEarSelect")).catch(() => {});
      if (gv("ashLoudnessSelect") != null) fetchAshEqFir("elf", gv("ashLoudnessSelect")).catch(() => {});
      fetchAshHpRolloffFir(on("ashHpRolloffCheck")).catch(() => {});
    }
    const xo = parseFloat(gv("ashLfXoverSlider")) || 0;
    if (typeof fetchAshLfBrir === "function" && xo >= 8 && gv("ashLfExtSelect") && gv("ashLfExtSelect") !== "none") {
      fetchAshLfBrir(gv("ashLfExtSelect")).catch(() => {});
    }
    // Warm only the raw bytes (IDB-cached): fetchAshNpyMatrix would pin the
    // parsed 3.5 MB matrix in ashState.npyCache for the page lifetime.
    // Synthesis parses on demand (overlapped with worker stages).
    if (typeof fetchAshArrayBuffer === "function" && typeof ASH_GITHUB_RAW_BASE !== "undefined") {
      fetchAshArrayBuffer(`${ASH_GITHUB_RAW_BASE}data/interim/hrir/intrp/hrir_averaged_reference.npy`).catch(() => {});
    }
  } catch (_) {}
}

// Pre-warm on idle after load: spawn only TWO workers and round-trip a
// ping so importScripts + JIT + WASM compile happen before the first
// synthesis, without holding the full pool resident for users who may
// never generate. Sessions top the pool up to the full target on demand.
// Also triggered by Generate-button intent (pointerdown/focus) so a click
// that lands before the idle callback still overlaps the spawn. The pool
// lifecycle is a short 3 s idle teardown): speed after a hard reload
// comes from the disk caches (Cache Storage / service worker / IDB), not
// from retaining workers.
function prewarmAshWorkers() {
  if (ashPrewarmed && ashWorkerPool.recs && ashWorkerPool.recs.some((r) => !r.failed)) return;
  ashPrewarmed = true;
  prefetchAshEqSub();
  // Deliberately no initAshMainCore() here: the main-thread instance stays
  // unloaded at idle (workers compile their own from Cache Storage for the
  // ping); createAshWorkerSession performs the lazy init at first synthesis.
  try {
    if (typeof Worker === "undefined") return;
    const recs = ensureAshWorkerRecords(2);
    for (const rec of recs) ashWorkerCall(rec, { type: "ping" }).catch(() => {});
    scheduleAshPoolTeardown(); // don't hold even the warm pair indefinitely
  } catch (_) {}
}
try {
  const synBtnPre = document.getElementById("ashSynthesizeBtn");
  if (synBtnPre) {
    synBtnPre.addEventListener("pointerdown", () => prewarmAshWorkers(), { passive: true });
    synBtnPre.addEventListener("focus", () => prewarmAshWorkers(), { passive: true });
  }
} catch (_) {}
// No workers spawn and no EQ/LF prefetch runs at load (idle memory first):
// the pointerdown/focus intent above triggers prewarmAshWorkers (which also
// prefetches) so the spawn overlaps the Generate click; sessions spawn on
// demand regardless. Disk caches keep that first spawn cheap.
// The main-thread Instance is retained once created (boot gate at load):
// synchronous recalculateAll/IR-prep/spectra paths are mandatory-WASM with
// no JS kernels, so the instance must stay live (see warmAshCoreModule).
// Release all worker memory when the page goes away.
try { document.addEventListener("pagehide", () => terminateAshWorkerPool()); } catch (_) {}
