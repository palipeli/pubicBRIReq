/**
 * Main-thread side of the ASH worker pool (js/22-ash-worker.js).
 *
 * Workers import the same DSP kernels the page uses, keep their grid rows
 * resident between stages, and are partitioned by elevation so that the
 * order-sensitive reductions (per-elevation dB means) accumulate in exactly
 * the main thread's order. Any failure (no Worker support, script error,
 * task exception) fails the session and the caller falls back to the
 * original main-thread implementation unchanged.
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

const ashWorkerPool = { recs: null, nextId: 1 };

// Main-thread ash-core instance for the synchronous analyzer path
// (js/04 octave smoothing; recalculateAll is synchronous app-wide, so a
// worker round-trip would dominate the ~1 ms compute). The JS kernel in
// js/04 is retained ONLY as bootstrap until this async load completes
// (and if load fails); once ready, applyOctaveSmoothing delegates here.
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
function initAshMainCore() {
  if (ashMainCoreState.ex) return Promise.resolve(ashMainCoreState.ex);
  if (ashMainCoreState.failed) return Promise.resolve(null);
  if (!ashMainCoreState.ready) {
    ashMainCoreState.ready = (async () => {
      try {
        const file = ashDetectMainSimd() ? "ash-core-simd.wasm" : "ash-core.wasm";
        const qs = ASH_WORKER_SCRIPT_VERSION ? `?v=${ASH_WORKER_SCRIPT_VERSION}` : "";
        const url = new URL(`vendor/ash-core/${file}${qs}`, document.baseURI).href;
        const res = await fetch(url);
        if (!res.ok) throw new Error(`ash-core fetch failed (${res.status})`);
        let mod;
        if (typeof WebAssembly.compileStreaming === "function") {
          try { mod = await WebAssembly.compileStreaming(res.clone()); } catch (_) { mod = null; }
        }
        if (!mod) {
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
        try { console.warn("ash-core main-thread unavailable, JS octave smoothing:", err); } catch (_) {}
        return null;
      }
    })();
  }
  return ashMainCoreState.ready;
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
const _ashMainRsTapsCache = new Map();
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
    const h = firwinKaiserLowpassAsh(2 * halfLen + 1, 1 / maxRate, 5.0);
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

// Worker-count budget: leave one core for the main thread and cap at 8
// (the pre-WASM pool size). Each idle worker still costs a JS heap plus a
// WASM instance even before any SOFA/room data is staged, so spawning
// hc-1 workers on many-thread machines ballooned resident memory far
// past ~200 MB. Prewarm spawns only 2; sessions top up on demand, and
// the pool is terminated after 45 s idle (see scheduleAshPoolTeardown).
function ashWorkerTargetCount() {
  return Math.max(1, Math.min(8, (navigator.hardwareConcurrency || 2) - 1));
}
let ashPoolIdleTimer = null;
function cancelAshPoolTeardown() {
  if (ashPoolIdleTimer) { clearTimeout(ashPoolIdleTimer); ashPoolIdleTimer = null; }
}
function terminateAshWorkerPool() {
  cancelAshPoolTeardown();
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
  ashPoolIdleTimer = setTimeout(() => {
    ashPoolIdleTimer = null;
    // A live session owns the pool — retry later instead of killing it.
    if ((ashWorkerPool.activeSessions || 0) > 0) { scheduleAshPoolTeardown(); return; }
    terminateAshWorkerPool();
  }, 10000);
}
function spawnAshWorker() {
  const url = `js/22-ash-worker.js${ASH_WORKER_SCRIPT_VERSION ? `?v=${ASH_WORKER_SCRIPT_VERSION}` : ""}`;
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

function createAshWorkerSession(maxWorkers) {
  try {
    if (typeof Worker === "undefined") return null;
    const recs = ensureAshWorkerRecords(maxWorkers);
    if (!recs || !recs.length) return null;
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
          // older js/22): fall back to the legacy full-upload init that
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
      scaleRows(factor) {
        return session.broadcast("scaleRows", { factor });
      },
      forceSymmetry(mode) {
        return session.broadcast("forceSymmetry", { mode });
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
      // Whole js/16 spectrum-shaping stages in the ash-core (prepare +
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
      // js/16 normalize_brir_band: channel subsets across ALL workers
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
      async alignSubBrir(subIr, brirSample, fCrossover, orderVar, nfft) {
        const subFlat = new Float32Array(2 * nfft);
        subFlat.set(subIr[0].subarray(0, Math.min(subIr[0].length, nfft)), 0);
        subFlat.set(subIr[1].subarray(0, Math.min(subIr[1].length, nfft)), nfft);
        const brirF32 = Float32Array.from(brirSample.subarray(0, Math.min(brirSample.length, nfft)));
        const res = await session.statelessCall({
          type: "alignSubBrir", subFlat, brirSample: brirF32, fCrossover, orderVar, nFft: nfft,
        }, [subFlat.buffer, brirF32.buffer]);
        if (!res || !Array.isArray(res.subIr) || res.subIr.length !== 2 ||
            res.subIr.some((ch) => !ch || ch.length !== nfft)) throw new Error("alignSubBrir: bad result");
        return res.subIr;
      },
      // Sparse-CTF reference sums (js/16 adjustCtf): stage the reference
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
        if (payload.sectorChs && payload.sectorChs.length && !customFlat) {
          const nSec = payload.sectorChs.length;
          session.azShardedRoom = true;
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
        session.azShardedRoom = false;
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
          const stride = payload.subIr[0].length;
          subFlat = new Float32Array(2 * stride);
          subFlat.set(payload.subIr[0], 0);
          subFlat.set(payload.subIr[1], stride);
        }
        return session.broadcast("setLf", {
          subFlat, hpSos: payload.hpSos, fbFiltering: payload.fbFiltering,
          invAvgB: payload.invAvgB, subActive: payload.subActive
        });
      },
      // Replicate needed grid rows (or full grid if neededElevs is omitted)
      // to every worker so DF calibration, postPeak, and capturePairs run on
      // resident WASM grid cells without re-sending HRIR data.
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
          session.gridReplicated = true;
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
        session.gridReplicated = true;
      },
      async dfCalibTiles(elevDegs, onProgress) {
        const W = session.recs.length;
        const byWorker = Array.from({ length: W }, () => []);
        let totalTiles = 0;
        for (const elevDeg of elevDegs) {
          const ei = Math.trunc((elevDeg + 60) / 5);
          for (let wi = 0; wi < W; wi++) {
            const [az0, az1] = session.azRangeForWorker(wi);
            if (az1 > az0) {
              byWorker[wi].push({ ei, elevDeg, az0, az1 });
              totalTiles++;
            }
          }
        }
        const fracs = new Array(W).fill(0);
        const results = await Promise.all(session.recs.map((rec, wi) => {
          const wt = byWorker[wi];
          if (!wt.length) return Promise.resolve(null);
          return ashWorkerCall(rec, { type: "dfCalibTiles", tiles: wt }, (frac, label) => {
            fracs[wi] = frac || 0;
            if (onProgress) {
              const done = byWorker.reduce((acc, t, w2) => acc + t.length * fracs[w2], 0);
              onProgress(done / Math.max(1, totalTiles), label);
            }
          });
        }));
        const byElev = new Map();
        results.forEach((res, wi) => {
          if (!byWorker[wi].length) return;
          if (!res || !Array.isArray(res.partials) || res.partials.length !== byWorker[wi].length) throw new Error("dfCalibTiles: bad result");
          res.partials.forEach((p, pi) => {
            const t = byWorker[wi][pi];
            if (!p || p.ei !== t.ei || !p.sumDb || p.sumDb.length !== 32769) throw new Error("dfCalibTiles: bad partial");
            if (!byElev.has(t.elevDeg)) byElev.set(t.elevDeg, []);
            byElev.get(t.elevDeg).push({ az0: t.az0, sumDb: p.sumDb, count: p.count });
          });
        });
        return elevDegs.map((elevDeg) => {
          const parts = (byElev.get(elevDeg) || []).sort((a, b) => a.az0 - b.az0);
          const avg = new Float64Array(32769);
          let cnt = 0;
          for (const part of parts) {
            for (let b = 0; b < 32769; b++) avg[b] += part.sumDb[b];
            cnt += part.count;
          }
          if (cnt !== ASH_GRID_AZIMS.length * 2) throw new Error("dfCalibTiles: incomplete elevation");
          for (let b = 0; b < 32769; b++) avg[b] /= cnt;
          return avg;
        });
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
      // Post-peak work: when the full grid is resident in every worker (after
      // setGrid), send ONLY tiny Int32Array [ei, aIdx] direction indices (500x
      // less IPC than sending Float64 HRIR cells). Falls back to postPeakBatch
      // only if setGrid did not run.
      async postPeak(postGrid, grid, onProgress) {
        const dirs = [];
        for (const elevDeg of postGrid.elevs) {
          const ei = Math.trunc((elevDeg + 60) / 5);
          for (const azDeg of postGrid.azims) dirs.push({ ei, azDeg, aIdx: Math.trunc(azDeg / 5) });
        }
        const W = session.recs.length;
        if (session.gridReplicated) {
          const buckets = Array.from({ length: W }, () => []);
          for (const d of dirs) buckets[session.ownerOfAz(d.aIdx)].push(d);
          let doneDirs = 0;
          const results = await Promise.all(buckets.map((bucket, wi) => {
            if (!bucket.length) return Promise.resolve(null);
            const packed = new Int32Array(bucket.length * 2);
            for (let k = 0; k < bucket.length; k++) {
              packed[k * 2] = bucket[k].ei;
              packed[k * 2 + 1] = bucket[k].aIdx;
            }
            return ashWorkerCall(session.recs[wi], { type: "postPeakGridDirs", dirs: packed, count: bucket.length }, undefined, [packed.buffer])
              .then((res) => {
                doneDirs += bucket.length;
                if (onProgress) onProgress(doneDirs / Math.max(1, dirs.length), "Stage 6/6: Computing export peak over post grid...");
                return res;
              });
          }));
          let peak = 0;
          for (const res of results) if (res && isFinite(res.peak)) peak = Math.max(peak, res.peak);
          return peak;
        }
        const targetBatches = Math.max(W, W * 6);
        const chunkSize = Math.max(1, Math.ceil(dirs.length / targetBatches));
        const batches = [];
        for (let i = 0; i < dirs.length; i += chunkSize) batches.push(dirs.slice(i, i + chunkSize));
        const batchWorkers = batches.map((_, bi) => bi % W);
        const batchFracs = new Array(batches.length).fill(0);
        const results = await Promise.all(batches.map((batch, bi) => {
          const wi = batchWorkers[bi];
          const items = batch.map((d) => ({ azDeg: d.azDeg, L: grid[d.ei][d.aIdx].L, R: grid[d.ei][d.aIdx].R }));
          return ashWorkerCall(session.recs[wi], { type: "postPeakBatch", items }, (frac, label) => {
            batchFracs[bi] = frac || 0;
            if (onProgress) {
              const done = batches.reduce((acc, b, bj) => acc + b.length * batchFracs[bj], 0);
              onProgress(done / Math.max(1, dirs.length), label);
            }
          });
        }));
        let peak = 0;
        for (const res of results) if (res && isFinite(res.peak)) peak = Math.max(peak, res.peak);
        return peak;
      },
      // Capture pairs (js/17 captureDirs): grid rows are resident only on
      // their elevation-owner worker, so items MUST route by ownerOfElev
      // (round-robin would read zeroed rows). Returns null on any failure
      // (caller falls back to the main-thread loop; worker state is intact).
      async capturePairs(items, exportScale, exportFs, cropSamples) {
        try {
          const W = session.recs.length;
          const buckets = Array.from({ length: W }, () => []);
          items.forEach((item, idx) => {
            const wi = (session.gridReplicated && session.azShardedRoom)
              ? session.ownerOfAz(Math.trunc(((item.azDeg % 360) + 360) % 360 / 5))
              : session.ownerOfElev(item.ei);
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
// the js/14 helper). Channel slices are transferred zero-copy after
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

// Worker-backed equivalent of buildAshHrirGridDataset's stages. The
// main-thread-only steps (elevation averaging, min-phase FIR design, sparse
// CTF adjustment, CTF magnitudes) are replicated here in the same order.
async function buildAshHrirGridDatasetWorker(src, opts, session) {
  const dfNf = 65536, dfHalf = (dfNf >> 1) + 1;
  const assembleGrid = (segments) => {
    const perElev = ASH_GRID_AZIMS.length * 2 * ASH_TOTAL_SAMPLES_HRIR;
    const flat = new Float32Array(ASH_GRID_ELEVS.length * perElev);
    for (const seg of segments) {
      flat.set(seg.flat, seg.ei * perElev);
    }
    const grid = ASH_GRID_ELEVS.map((_, ei) => ASH_GRID_AZIMS.map((__, a) => {
      const base = ei * perElev + a * 2 * ASH_TOTAL_SAMPLES_HRIR;
      return {
        L: flat.subarray(base, base + ASH_TOTAL_SAMPLES_HRIR),
        R: flat.subarray(base + ASH_TOTAL_SAMPLES_HRIR, base + 2 * ASH_TOTAL_SAMPLES_HRIR)
      };
    }));
    grid._flat = flat;
    return grid;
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
    if (typeof fetchAshNpyMatrix === "function") {
      fetchAshNpyMatrix("data/interim/hrir/intrp/hrir_averaged_reference.npy").catch(() => {});
    }
  } catch (_) {}
}

// Pre-warm on idle after load: spawn only TWO workers and round-trip a
// ping so importScripts + JIT + WASM compile happen before the first
// synthesis, without holding the full pool resident for users who may
// never generate. Sessions top the pool up to the full target on demand.
function prewarmAshWorkers() {
  prefetchAshEqSub();
  initAshMainCore().finally(() => {
    try {
      if (typeof Worker === "undefined") return;
      const recs = ensureAshWorkerRecords(2);
      for (const rec of recs) ashWorkerCall(rec, { type: "ping" }).catch(() => {});
      scheduleAshPoolTeardown(); // don't hold even the warm pair indefinitely
    } catch (_) {}
  });
}
if (typeof requestIdleCallback === "function") requestIdleCallback(() => prewarmAshWorkers(), { timeout: 4000 });
else setTimeout(prewarmAshWorkers, 1000);
// Start the main-thread core immediately (not idle-gated): the analyzer's
// synchronous recalculateAll delegates to it as soon as it is ready.
initAshMainCore();
// Release all worker memory when the page goes away.
try { document.addEventListener("pagehide", () => terminateAshWorkerPool()); } catch (_) {}
