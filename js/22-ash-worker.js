/**
 * ASH synthesis worker. All DSP kernels run in the ash-core WASM core
 * (native/ash-core, vendor/ash-core, ABI 1) — there is intentionally NO
 * JS fallback in the worker: if the core cannot load or a task fails, the
 * error propagates and the page session fails (js/23). The imported page
 * scripts (02/03/14/16a/16) supply only staging/design helpers reused by
 * the glue (SOS/Kaiser design, EffeTune IR prep, auditory window, BS.1770
 * coefficients). The worker only ever receives plain typed-array data and
 * task indices; all DOM/fetch/AudioContext work stays on the main thread.
 * Tasks are partitioned by grid elevation so per-elevation reductions keep
 * the main thread's accumulation order.
 */
const _ashWorkerVer = new URLSearchParams(self.location.search).get("v");
const _ashWorkerSfx = _ashWorkerVer ? `?v=${_ashWorkerVer}` : "";
importScripts(
  `02-dsp-utilities.js${_ashWorkerSfx}`,
  `03-brir-fft-and-parsers.js${_ashWorkerSfx}`,
  `14-mushra-loudness-and-generation.js${_ashWorkerSfx}`,
  `16a-ash-catalog.js${_ashWorkerSfx}`,
  `16-ash-toolset.js${_ashWorkerSfx}`
);

// JS-side staging retained by the glue (the DSP state itself lives in the
// WASM core): smoothing input for kernel design, CTF reference metadata.
const ashW = {
  smoothData: null,
  ctfRef: null // {values,nCh,nSamp} staged by setCtfRef tasks
};

function ashWReset() {
  ashW.smoothData = null;
  ashW.ctfRef = null;
}

// =========================================================================
// ASH WASM core (native/ash-core, vendor/ash-core, ABI 1) — the only
// engine in this worker. One single-threaded instance per worker
// (parallelism stays in the js/23 pool); any load/task failure errors
// the task so js/23 fails the session and generation aborts.
// =========================================================================
const ashWasmState = { ex: null, ready: null, failed: false, externalMod: null };
const ashWR = { present: new Set(), roomNfft: 0 };
const _ashRsTapsCache = new Map();

function ashGetResamplePlan(srcFs, dstFs) {
  let up = Math.round(dstFs), down = Math.round(srcFs);
  const g = gcdAsh(up, down);
  up = Math.trunc(up / g); down = Math.trunc(down / g);
  const maxRate = Math.max(up, down);
  const halfLen = 10 * maxRate;
  const key = `${up}/${down}`;
  let taps = _ashRsTapsCache.get(key);
  if (!taps) {
    const h = firwinKaiserLowpassAsh(2 * halfLen + 1, 1 / maxRate, 5.0);
    for (let i = 0; i < h.length; i++) h[i] *= up;
    taps = Float32Array.from(h);
    _ashRsTapsCache.set(key, taps);
  }
  return { up, down, halfLen, taps };
}

function ashResampleExactWasm(ex, chF32, srcFs, dstFs) {
  if (srcFs === dstFs) return chF32.slice();
  const { up, down, halfLen, taps } = ashGetResamplePlan(srcFs, dstFs);
  if (up === 1 && down === 1) return chF32.slice();
  const nIn = chF32.length;
  const nOut = Math.floor((nIn * up) / down) + ((nIn * up) % down !== 0 ? 1 : 0);
  const targetLen = roundHalfEven((nIn * dstFs) / srcFs);
  const xA = awAlloc(ex, Float32Array, chF32);
  const tA = awAlloc(ex, Float32Array, taps);
  const oA = awOut(ex, Float32Array, Math.max(nOut, targetLen));
  try {
    ex.resample_poly(xA.ptr, nIn, tA.ptr, taps.length, up, down, halfLen, oA.ptr, nOut);
    const out = new Float32Array(targetLen);
    out.set(oA.read().subarray(0, Math.min(nOut, targetLen)));
    return out;
  } finally {
    awFree(ex, xA); awFree(ex, tA); awFree(ex, oA);
  }
}

function ashDetectSimd() {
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

function ashInitWasm(precompiledMod) {
  if (precompiledMod && !ashWasmState.externalMod) ashWasmState.externalMod = precompiledMod;
  if (ashWasmState.ex) return Promise.resolve(ashWasmState.ex);
  if (ashWasmState.failed) return Promise.resolve(null);
  if (!ashWasmState.ready) {
    ashWasmState.ready = (async () => {
      try {
        let instance;
        if (ashWasmState.externalMod) {
          instance = await WebAssembly.instantiate(ashWasmState.externalMod, {});
        } else {
          const file = ashDetectSimd() ? "ash-core-simd.wasm" : "ash-core.wasm";
          const url = new URL(`../vendor/ash-core/${file}${_ashWorkerSfx}`, self.location.href).href;
          const res = await fetch(url);
          if (!res.ok) throw new Error(`ash-core fetch failed (${res.status})`);
          const bytes = await res.arrayBuffer();
          const inst = await WebAssembly.instantiate(bytes, {});
          instance = inst.instance;
        }
        const ex = instance.exports;
        if (!ex || typeof ex.abi_version !== "function" || ex.abi_version() !== 2) throw new Error("ash-core ABI mismatch (want 2)");
        ex.init();
        ashWasmState.ex = ex;
        return ex;
      } catch (err) {
        ashWasmState.failed = true;
        ashWasmState.ex = null;
        try { console.warn("ash-core WASM unavailable:", err); } catch (_) {}
        return null;
      }
    })();
  }
  return ashWasmState.ready;
}

function awAlloc(ex, Type, arr) {
  const ptr = ex.alloc_bytes(arr.byteLength);
  new Type(ex.memory.buffer, ptr, arr.length).set(arr);
  return { ptr, bytes: arr.byteLength, read: (T = Type, n = arr.length) => new T(ex.memory.buffer, ptr, n) };
}
function awOut(ex, Type, n) {
  const ptr = ex.alloc_bytes(n * Type.BYTES_PER_ELEMENT);
  return { ptr, bytes: n * Type.BYTES_PER_ELEMENT, read: (T = Type) => new T(ex.memory.buffer, ptr, n) };
}
function awFree(ex, a) { if (a) { try { ex.free_bytes(a.ptr, a.bytes); } catch (_) {} } }
function awPackFlat(ex, channelArrays, eachLen) {
  if (!channelArrays || !channelArrays.length) return null;
  const a = awOut(ex, Float32Array, channelArrays.length * eachLen);
  const v = a.read();
  channelArrays.forEach((ch, i) => v.set(ch.subarray ? ch.subarray(0, Math.min(ch.length, eachLen)) : ch, i * eachLen));
  return a;
}
function ashFlattenSos(sections) {
  const flat = new Float64Array((sections || []).length * 5);
  (sections || []).forEach((s, i) => { flat[i * 5] = s.b0; flat[i * 5 + 1] = s.b1; flat[i * 5 + 2] = s.b2; flat[i * 5 + 3] = s.a1; flat[i * 5 + 4] = s.a2; });
  return flat;
}
function ashFixKindOf(fix) {
  if (fix == null) return [0, 0, 0];
  if (typeof fix === "string") {
    const map = { flip_azimuth: 1, front_back: 2, left_start: 3, right_start: 4, invert_elevation: 5, back_cw_start: 6 };
    return [map[fix] || 0, 0, 0];
  }
  if (fix.kind === "offset") return [7, fix.az || 0, 0];
  if (fix.kind === "elevation_offset") return [8, 0, fix.el || 0];
  return [0, 0, 0];
}
function ashSortedPresent() { return [...ashWR.present].sort((a, b) => a - b); }

// Telemetry half of js/03 computeBrirSpectraData (verbatim arithmetic),
// with spectra supplied by the WASM core.
function ashWTelemetry(rawChs, idxLL, idxRR, spectra, fs, freqGridArr, nFft) {
  const L = rawChs[0].length;
  const findPeakSample = (arr) => { let maxV = 0, maxI = 0; for (let i = 0; i < arr.length; i++) { const a = Math.abs(arr[i]); if (a > maxV) { maxV = a; maxI = i; } } return maxI; };
  const peakLL = findPeakSample(rawChs[idxLL]);
  const peakRR = findPeakSample(rawChs[idxRR]);
  const itdMs = ((peakRR - peakLL) / fs) * 1000.0;
  const calcC50 = (arr) => {
    const split = Math.min(arr.length, Math.round(0.050 * fs));
    let eEarly = 0, eLate = 0;
    for (let i = 0; i < arr.length; i++) { const sq = arr[i] * arr[i]; if (i < split) eEarly += sq; else eLate += sq; }
    return eLate > 1e-24 ? 10.0 * Math.log10(Math.max(1e-24, eEarly) / eLate) : 40.0;
  };
  const c50L = calcC50(rawChs[idxLL]);
  const c50R = calcC50(rawChs[idxRR]);
  const ll = rawChs[idxLL];
  let totE = 0;
  for (let i = 0; i < ll.length; i++) totE += ll[i] * ll[i];
  let remE = totE;
  let idxM5 = -1, idxM25 = -1;
  for (let i = 0; i < ll.length; i++) {
    remE -= ll[i] * ll[i];
    const db = 10.0 * Math.log10(Math.max(1e-30, remE) / Math.max(1e-30, totE));
    if (idxM5 < 0 && db <= -5.0) idxM5 = i;
    if (idxM25 < 0 && db <= -25.0) { idxM25 = i; break; }
  }
  const rt60Ms = idxM5 >= 0 && idxM25 > idxM5 ? ((idxM25 - idxM5) / fs) * 3.0 * 1000.0 : (L / fs) * 1000.0;
  let eL1k = 0, eR1k = 0, cnt1k = 0;
  for (let i = 0; i < freqGridArr.length; i++) {
    if (freqGridArr[i] >= 891.0 && freqGridArr[i] <= 1122.0) {
      eL1k += spectra[0].magSq[i] + spectra[2].magSq[i];
      eR1k += spectra[3].magSq[i] + spectra[1].magSq[i];
      cnt1k++;
    }
  }
  const gain1kDb = 10.0 * Math.log10(Math.max(1e-24, (eL1k + eR1k) / Math.max(1, 2 * cnt1k)));
  const ild1kDb = 10.0 * Math.log10(Math.max(1e-24, eR1k) / Math.max(1e-24, eL1k));
  return { itdMs, ild1kDb, c50L, c50R, gain1kDb, binRes: fs / nFft, rt60Ms };
}

async function ashWHandleWasm(m, progress) {
  const ex = ashWasmState.ex;
  const DF_HALF_W = 32769;
  switch (m.type) {
    case "ping": return {};
    case "reset": {
      try { ex.init(); } catch (_) {}
      ashWR.present.clear();
      ashWReset();
      return {};
    }
    // Legacy full-upload init, retained ONLY as a compat path for stale
    // cached workers (e.g. a service worker serving a previous js/22):
    // the pool falls back to this when initSofaPositions is unknown.
    case "initSofa": {
      ex.init();
      ashWR.present.clear();
      const sofa = m.sofa;
      const lpSos = designButterworthSosAsh(10000, 44100, 8, "lp");
      let populateSamples = Math.min(ASH_TOTAL_SAMPLES_HRIR, sofa.irLen);
      if (sofa.fs !== 44100) populateSamples = roundHalfEven((populateSamples * 44100) / sofa.fs);
      const [fixKind, fixA, fixB] = ashFixKindOf(ashDirFixFromUi(m.dirFixUi));
      const irA = awAlloc(ex, Float32Array, sofa.irFlat);
      const posA = awAlloc(ex, Float32Array, sofa.sourcePositions);
      const lpA = awAlloc(ex, Float64Array, ashFlattenSos(lpSos));
      try {
        ex.sofa_init(sofa.fs, sofa.nMeasurements, sofa.nReceivers, sofa.irLen,
          irA.ptr, sofa.irFlat.length, posA.ptr, sofa.sourcePositions.length,
          populateSamples, lpA.ptr, lpSos.length, fixKind, fixA, fixB);
        if (sofa.fs !== 44100) {
          let up = Math.round(44100), down = Math.round(sofa.fs);
          const g = gcdAsh(up, down);
          up = Math.trunc(up / g); down = Math.trunc(down / g);
          const maxRate = Math.max(up, down);
          const halfLen = 10 * maxRate;
          const key = `${up}/${down}`;
          if (!_ashRsTapsCache.has(key)) {
            const h = firwinKaiserLowpassAsh(2 * halfLen + 1, 1 / maxRate, 5.0);
            for (let i = 0; i < h.length; i++) h[i] *= up;
            _ashRsTapsCache.set(key, h);
          }
          const taps = _ashRsTapsCache.get(key);
          const tA = awAlloc(ex, Float32Array, taps);
          try { ex.set_resample_taps(tA.ptr, taps.length, up, down, halfLen); } finally { awFree(ex, tA); }
        }
      } finally { awFree(ex, irA); awFree(ex, posA); awFree(ex, lpA); }
      return {};
    }
    case "initSofaPositions": {
      ex.init();
      ashWR.present.clear();
      const sofa = m.sofa;
      const lpSos = designButterworthSosAsh(10000, 44100, 8, "lp");
      let populateSamples = Math.min(ASH_TOTAL_SAMPLES_HRIR, sofa.irLen);
      if (sofa.fs !== 44100) populateSamples = roundHalfEven((populateSamples * 44100) / sofa.fs);
      const [fixKind, fixA, fixB] = ashFixKindOf(ashDirFixFromUi(m.dirFixUi));
      const posA = awAlloc(ex, Float32Array, sofa.sourcePositions);
      const lpA = awAlloc(ex, Float64Array, ashFlattenSos(lpSos));
      try {
        ex.sofa_init_positions(sofa.fs, sofa.nMeasurements, sofa.nReceivers, sofa.irLen,
          posA.ptr, sofa.sourcePositions.length,
          populateSamples, lpA.ptr, lpSos.length, fixKind, fixA, fixB);
        if (sofa.fs !== 44100) {
          let up = Math.round(44100), down = Math.round(sofa.fs);
          const g = gcdAsh(up, down);
          up = Math.trunc(up / g); down = Math.trunc(down / g);
          const maxRate = Math.max(up, down);
          const halfLen = 10 * maxRate;
          const key = `${up}/${down}`;
          if (!_ashRsTapsCache.has(key)) {
            const h = firwinKaiserLowpassAsh(2 * halfLen + 1, 1 / maxRate, 5.0);
            for (let i = 0; i < h.length; i++) h[i] *= up;
            _ashRsTapsCache.set(key, h);
          }
          const taps = _ashRsTapsCache.get(key);
          const tA = awAlloc(ex, Float32Array, taps);
          try { ex.set_resample_taps(tA.ptr, taps.length, up, down, halfLen); } finally { awFree(ex, tA); }
        }
      } finally { awFree(ex, posA); awFree(ex, lpA); }
      return {};
    }
    case "sofaNearestRows": {
      const eis = m.elevIndices;
      const eA = awAlloc(ex, Int32Array, Int32Array.from(eis));
      const oA = awOut(ex, Int32Array, eis.length * ASH_GRID_AZIMS.length);
      ex.sofa_nearest_rows(eA.ptr, eis.length, oA.ptr);
      const nearestAll = oA.read().slice();
      awFree(ex, eA); awFree(ex, oA);
      return { nearestAll, transfer: [nearestAll.buffer] };
    }
    case "setSofaIrSubset": {
      const irA = awAlloc(ex, Float32Array, m.irFlat);
      const rA = awAlloc(ex, Int32Array, m.remap);
      try { ex.sofa_set_ir_subset(irA.ptr, m.irFlat.length, rA.ptr, m.remap.length); }
      finally { awFree(ex, irA); awFree(ex, rA); }
      return {};
    }
    case "buildRows": {
      const eis = m.elevIndices;
      const nearestAll = new Int32Array(eis.length * ASH_GRID_AZIMS.length);
      eis.forEach((ei) => ashWR.present.add(ei));
      const eA = awOut(ex, Int32Array, 1);
      const nA = awOut(ex, Int32Array, ASH_GRID_AZIMS.length);
      try {
        eis.forEach((ei, pos) => {
          eA.read(Int32Array)[0] = ei;
          ex.build_rows(eA.ptr, 1, nA.ptr);
          nearestAll.set(nA.read(Int32Array), pos * ASH_GRID_AZIMS.length);
          progress((pos + 1) / Math.max(1, eis.length), "Stage 1/6: Building HRIR grid (nearest-direction mapping)...");
        });
      } finally { awFree(ex, eA); awFree(ex, nA); }
      if (m.wantFlat === false) {
        return { flat: null, nearestAll, transfer: [nearestAll.buffer] };
      }
      const per = ASH_GRID_AZIMS.length * 2 * ASH_TOTAL_SAMPLES_HRIR;
      const eAll = awAlloc(ex, Int32Array, Int32Array.from(eis));
      const oA = awOut(ex, Float32Array, eis.length * per);
      ex.collect_rows(eAll.ptr, eis.length, oA.ptr);
      const flat = oA.read().slice();
      awFree(ex, eAll); awFree(ex, oA);
      return { flat, nearestAll, transfer: [flat.buffer, nearestAll.buffer] };
    }
    case "collectRows": {
      const eis = ashSortedPresent();
      const per = ASH_GRID_AZIMS.length * 2 * ASH_TOTAL_SAMPLES_HRIR;
      const eA = awAlloc(ex, Int32Array, Int32Array.from(eis));
      const oA = awOut(ex, Float32Array, eis.length * per);
      ex.collect_rows(eA.ptr, eis.length, oA.ptr);
      const flat = oA.read().slice();
      awFree(ex, eA); awFree(ex, oA);
      return { eis, flat, transfer: [flat.buffer] };
    }
    case "scaleRows": ex.scale_rows(m.factor); return {};
    case "forceSymmetry": ex.force_symmetry(m.mode === "Mirror Left" ? 1 : 0); return {};
    case "roundRows": return {}; // grid is native f32 in the core
    case "dfEqRows": {
      const eis = ashSortedPresent();
      const avgs = []; const transfer = [];
      const eA = awOut(ex, Int32Array, 1);
      const oA = awOut(ex, Float32Array, DF_HALF_W);
      try {
        eis.forEach((ei, k) => {
          eA.read(Int32Array)[0] = ei;
          ex.df_eq_rows(eA.ptr, 1, oA.ptr);
          const avg = oA.read().slice();
          avgs.push({ ei, avg }); transfer.push(avg.buffer);
          progress((k + 1) / Math.max(1, eis.length), "Stage 2/6: HRIR diffuse-field EQ (averaging elevations)...");
        });
      } finally { awFree(ex, eA); awFree(ex, oA); }
      return { avgs, transfer };
    }
    case "applyFir256": {
      const firA = awAlloc(ex, Float32Array, m.fir256);
      const eis = ashSortedPresent();
      const eA = awAlloc(ex, Int32Array, Int32Array.from(eis));
      try { ex.apply_fir256(firA.ptr, m.fir256.length, eA.ptr, eis.length); }
      finally { awFree(ex, eA); awFree(ex, firA); }
      return {};
    }
    case "applyLfSuppression": {
      let sos = [], zp = 0;
      if (m.cutoffHz >= 8) {
        if (m.zeroPhase) { sos = designButterworthSosAsh(m.cutoffHz, 44100, Math.max(1, Math.floor(9 / 2)), "hp"); zp = 1; }
        else sos = designButterworthSosAsh(m.cutoffHz, 44100, 9, "hp");
      }
      const sA = awAlloc(ex, Float64Array, ashFlattenSos(sos));
      const eis = ashSortedPresent();
      const eA = awAlloc(ex, Int32Array, Int32Array.from(eis));
      try { ex.apply_lf_suppression(sA.ptr, sos.length, zp, eA.ptr, eis.length); }
      finally { awFree(ex, eA); awFree(ex, sA); }
      return {};
    }
    case "setRoom": {
      ashWR.roomNfft = m.nFft;
      if (typeof ex.room_sector_write_ptr === "function" && (m.sectorFlat !== undefined || m.customFlat !== undefined)) {
        const nSec = m.nSec || 0;
        if (m.sectorFlat && m.sectorFlat.length) {
          const ptr = ex.room_sector_write_ptr(m.sectorFlat.length);
          new Float32Array(ex.memory.buffer, ptr, m.sectorFlat.length).set(m.sectorFlat);
        }
        const hasCustom = Boolean(m.customFlat && m.customFlat.length);
        if (hasCustom) {
          const ptr = ex.room_custom_write_ptr(m.customFlat.length);
          new Float32Array(ex.memory.buffer, ptr, m.customFlat.length).set(m.customFlat);
        }
        if (m.slotMap && typeof ex.commit_room_slots === "function") {
          const smA = awAlloc(ex, Int32Array, m.slotMap);
          try {
            ex.commit_room_slots(smA.ptr, nSec, m.nSlots || 0, hasCustom ? 1 : 0, m.flAzDeg, m.frAzDeg, m.nFft);
          } finally { awFree(ex, smA); }
        } else {
          ex.commit_room(nSec, hasCustom ? 1 : 0, m.flAzDeg, m.frAzDeg, m.nFft);
        }
        return {};
      }
      const secChs = m.sectorChs ? m.sectorChs.flat() : null;
      const secA = secChs ? awPackFlat(ex, secChs, m.nFft) : null;
      const custA = m.customRoomChs ? awPackFlat(ex, m.customRoomChs, m.nFft) : null;
      try {
        ex.set_room(secA ? secA.ptr : 0, m.sectorChs ? m.sectorChs.length : 0,
          custA ? custA.ptr : 0, m.flAzDeg, m.frAzDeg, m.nFft);
      } finally { awFree(ex, secA); awFree(ex, custA); }
      return {};
    }
    case "setLf": {
      const hpA = awAlloc(ex, Float64Array, ashFlattenSos(m.hpSos));
      try {
        if (typeof ex.lf_sub_write_ptr === "function" && m.subFlat !== undefined) {
          const hasSub = Boolean(m.subActive && m.subFlat && m.subFlat.length);
          if (hasSub) {
            const ptr = ex.lf_sub_write_ptr(m.subFlat.length);
            new Float32Array(ex.memory.buffer, ptr, m.subFlat.length).set(m.subFlat);
          }
          ex.commit_lf(hasSub ? 1 : 0, hpA.ptr, (m.hpSos || []).length, m.fbFiltering ? 1 : 0, m.invAvgB, m.subActive ? 1 : 0);
          return {};
        }
        const stride = ashWR.roomNfft || (m.subIr ? m.subIr[0].length : 0);
        const subA = (m.subActive && m.subIr) ? awPackFlat(ex, m.subIr, stride) : null;
        try {
          ex.set_lf(subA ? subA.ptr : 0, subA ? 2 * stride : 0, hpA.ptr, (m.hpSos || []).length,
            m.fbFiltering ? 1 : 0, m.invAvgB, m.subActive ? 1 : 0);
        } finally { awFree(ex, subA); }
      } finally { awFree(ex, hpA); }
      return {};
    }
    case "dfCalib": {
      const avgs = []; const transfer = [];
      const eA = awOut(ex, Int32Array, 1);
      const oA = awOut(ex, Float32Array, DF_HALF_W);
      try {
        m.elevDegs.forEach((elevDeg, k) => {
          eA.read(Int32Array)[0] = m.gridEis[k];
          ex.df_calib(eA.ptr, 1, oA.ptr);
          const avg = oA.read().slice();
          avgs.push({ elevDeg, avg }); transfer.push(avg.buffer);
          progress((k + 1) / Math.max(1, m.elevDegs.length), `Stage 5/6: DF calibration elevation ${elevDeg}°...`);
        });
      } finally { awFree(ex, eA); awFree(ex, oA); }
      return { avgs, transfer };
    }
    case "setEq": {
      const eqA = awAlloc(ex, Float32Array, m.eqFilter);
      const legacyFlat = new Float64Array((m.legacyBiquads || []).length * 5);
      (m.legacyBiquads || []).forEach((bq, i) => { legacyFlat[i * 5] = bq.b0; legacyFlat[i * 5 + 1] = bq.b1; legacyFlat[i * 5 + 2] = bq.b2; legacyFlat[i * 5 + 3] = bq.a1; legacyFlat[i * 5 + 4] = bq.a2; });
      const lgA = awAlloc(ex, Float64Array, legacyFlat);
      try { ex.set_eq(eqA.ptr, m.eqFilter.length, m.cropSamples, lgA.ptr, legacyFlat.length); }
      finally { awFree(ex, eqA); awFree(ex, lgA); }
      return {};
    }
    case "postPeakGridDirs": {
      const dA = awAlloc(ex, Int32Array, m.dirs);
      let peak = 0;
      try {
        peak = ex.post_peak_grid_dirs(dA.ptr, m.count);
      } finally { awFree(ex, dA); }
      return { peak };
    }
    case "postPeakBatch": {
      let peak = 0;
      const items = m.items;
      for (let s = 0; s < items.length; s += 8) {
        const chunk = items.slice(s, s + 8);
        const dA = awOut(ex, Float32Array, chunk.length * (1 + 2 * ASH_TOTAL_SAMPLES_HRIR));
        const v = dA.read();
        chunk.forEach((item, i) => {
          const base = i * (1 + 2 * ASH_TOTAL_SAMPLES_HRIR);
          v[base] = item.azDeg;
          v.set(item.L, base + 1);
          v.set(item.R, base + 1 + ASH_TOTAL_SAMPLES_HRIR);
        });
        peak = Math.max(peak, ex.post_peak_items(dA.ptr, chunk.length));
        awFree(ex, dA);
        progress((s + chunk.length) / Math.max(1, items.length), "Stage 6/6: Computing export peak over post grid...");
      }
      return { peak };
    }
    case "postPeak": {
      let peak = 0;
      const totalDirs = Math.max(1, m.gridEis.length * m.postAzims.length);
      let done = 0;
      const per = ASH_GRID_AZIMS.length * 2 * ASH_TOTAL_SAMPLES_HRIR;
      m.gridEis.forEach((ei) => {
        const eA = awAlloc(ex, Int32Array, [ei]);
        const oA = awOut(ex, Float32Array, per);
        ex.collect_rows(eA.ptr, 1, oA.ptr);
        const row = oA.read().slice();
        awFree(ex, eA); awFree(ex, oA);
        const dA = awOut(ex, Float32Array, m.postAzims.length * (1 + 2 * ASH_TOTAL_SAMPLES_HRIR));
        const v = dA.read();
        m.postAzims.forEach((azDeg, i) => {
          const base = i * (1 + 2 * ASH_TOTAL_SAMPLES_HRIR);
          const aIdx = Math.trunc(azDeg / 5);
          v[base] = azDeg;
          v.set(row.subarray((aIdx * 2) * ASH_TOTAL_SAMPLES_HRIR, (aIdx * 2 + 1) * ASH_TOTAL_SAMPLES_HRIR), base + 1);
          v.set(row.subarray((aIdx * 2 + 1) * ASH_TOTAL_SAMPLES_HRIR, (aIdx * 2 + 2) * ASH_TOTAL_SAMPLES_HRIR), base + 1 + ASH_TOTAL_SAMPLES_HRIR);
        });
        peak = Math.max(peak, ex.post_peak_items(dA.ptr, m.postAzims.length));
        awFree(ex, dA);
        done += m.postAzims.length;
        progress(done / totalDirs, "Stage 6/6: Computing export peak over post grid...");
      });
      return { peak };
    }
    case "computePairBatch": {
      const items = m.items;
      const crop = m.cropSamples;
      if (!items.length) return { pairs: [], transfer: [] };
      const metaA = awOut(ex, Float32Array, items.length * 4);
      const mv = metaA.read();
      items.forEach((item, i) => { mv[i * 4] = item.ei; mv[i * 4 + 1] = item.azDeg; mv[i * 4 + 2] = item.inPost ? 1 : 0; mv[i * 4 + 3] = item.pairGain; });
      const oA = awOut(ex, Float32Array, items.length * 2 * crop);
      ex.compute_pairs(metaA.ptr, items.length, m.exportScale, oA.ptr, crop);
      const ov = oA.read();
      const pairs = []; const transfer = [];
      items.forEach((item, i) => {
        let pair = [
          ov.slice(i * 2 * crop, i * 2 * crop + crop),
          ov.slice(i * 2 * crop + crop, i * 2 * crop + 2 * crop),
        ];
        if (m.exportFs && m.exportFs !== 44100) {
          pair = pair.map((ch) => ashResampleExactWasm(ex, ch, 44100, m.exportFs));
        }
        pairs.push(pair);
        transfer.push(pair[0].buffer, pair[1].buffer);
      });
      awFree(ex, metaA); awFree(ex, oA);
      return { pairs, transfer };
    }
    case "smoothGaussianOctave": {
      const n = m.halfMag.length;
      const dA = awAlloc(ex, Float64Array, m.halfMag);
      const oA = awOut(ex, Float32Array, n);
      try { ex.smooth_gaussian_octave(dA.ptr, n, m.fraction, oA.ptr); }
      finally { awFree(ex, dA); }
      const smoothed = Float64Array.from(oA.read());
      awFree(ex, oA);
      return { smoothed, transfer: [smoothed.buffer] };
    }
    case "levelSpectrumEnds": {
      const n = m.halfMag.length;
      const dA = awAlloc(ex, Float64Array, m.halfMag);
      const oA = awOut(ex, Float32Array, n);
      try { ex.level_spectrum_ends(dA.ptr, n, m.lowFreq, m.highFreq, m.nFft, m.fs, m.smoothWin, oA.ptr); }
      finally { awFree(ex, dA); }
      const leveled = Float64Array.from(oA.read());
      awFree(ex, oA);
      return { leveled, transfer: [leveled.buffer] };
    }
    case "buildMinPhaseFilter": {
      const dA = awAlloc(ex, Float64Array, m.halfMag);
      const oA = awOut(ex, Float32Array, m.truncateLen);
      try { ex.build_min_phase_filter(dA.ptr, m.halfMag.length, m.nFft, m.truncateLen, m.mode === "simple" ? 1 : 0, oA.ptr, m.truncateLen); }
      finally { awFree(ex, dA); }
      const filter = Float64Array.from(oA.read());
      awFree(ex, oA);
      return { filter, transfer: [filter.buffer] };
    }
    case "rfftMagnitude": {
      const dA = awAlloc(ex, Float32Array, m.data);
      const oA = awOut(ex, Float32Array, (m.nFft >> 1) + 1);
      try { ex.rfft_magnitude(dA.ptr, m.data.length, m.nFft, oA.ptr); }
      finally { awFree(ex, dA); }
      const magnitude = Float64Array.from(oA.read());
      awFree(ex, oA);
      return { magnitude, transfer: [magnitude.buffer] };
    }
    case "buildParametricEq": {
      const dA = awAlloc(ex, Float64Array, m.halfMagInv);
      const oA = awOut(ex, Float32Array, 8192);
      let cost;
      try { cost = ex.build_parametric_eq(dA.ptr, m.halfMagInv.length, m.lowHz, m.highHz, oA.ptr, 8192); }
      finally { awFree(ex, dA); }
      const impulse = Float64Array.from(oA.read());
      awFree(ex, oA);
      return { impulse, cost, transfer: [impulse.buffer] };
    }
    case "normalizeBandDbSum": {
      const pA = awAlloc(ex, Float32Array, m.channels);
      const oA = awOut(ex, Float64Array, 2);
      try {
        ex.normalize_band_db_sum(pA.ptr, m.channelCount, m.channelLen, m.segmentLen, m.nFft, m.fs, m.f0, m.f1, oA.ptr);
      } finally { awFree(ex, pA); }
      const vals = oA.read();
      const sumDb = vals[0]; const count = vals[1];
      awFree(ex, oA);
      return { sumDb, count };
    }
    case "alignSubBrir": {
      const lpSos = designButterworthSosAsh(m.fCrossover, 44100, Math.max(1, Math.trunc(m.orderVar / 2)), "lp");
      const subA = m.subFlat ? awAlloc(ex, Float32Array, m.subFlat) : awPackFlat(ex, m.subIr, m.nFft);
      const brA = awAlloc(ex, Float32Array, m.brirSample);
      const lpA = awAlloc(ex, Float64Array, ashFlattenSos(lpSos));
      const oA = awOut(ex, Float32Array, 2 * m.nFft);
      try {
        ex.align_sub_brir(subA.ptr, brA.ptr, lpA.ptr, lpSos.length, m.fCrossover, m.nFft, oA.ptr);
      } finally { awFree(ex, subA); awFree(ex, brA); awFree(ex, lpA); }
      const ov = oA.read();
      const subIr = [
        Float64Array.from(ov.subarray(0, m.nFft)),
        Float64Array.from(ov.subarray(m.nFft, 2 * m.nFft)),
      ];
      awFree(ex, oA);
      return { subIr, transfer: [subIr[0].buffer, subIr[1].buffer] };
    }
    case "analyzeBrir": {
      const { rawChs, fs, channelOrder, timeWindow, irParams } = m;
      const freqGridArr = m.freqGridArr || m.freqGrid;
      const L = rawChs[0].length;
      const nFft = nextPowerOf2(Math.max(2 * L, 65536));
      const energy = rawChs.map((ch) => { let e = 0; for (let i = 0; i < ch.length; i++) e += ch[i] * ch[i]; return e; });
      const outerGreater = (energy[0] + energy[3]) >= (energy[1] + energy[2]);
      const idxLL = 0;
      const idxLR = channelOrder === "LL_LR_RL_RR" ? 1 : 2;
      const idxRL = channelOrder === "LL_LR_RL_RR" ? 2 : 1;
      const idxRR = 3;
      const mappedRaw = [idxLL, idxLR, idxRL, idxRR].map((idx) => rawChs[idx]);
      const spectraSource = irParams ? prepareBrirEffeTune(mappedRaw, fs, irParams).channels : mappedRaw;
      const winAll = spectraSource.map((ch) => applyAuditoryWindow(ch, fs, timeWindow));
      const gn = freqGridArr.length;
      const allocs = winAll.map((w) => awAlloc(ex, Float32Array, w));
      const gA = awAlloc(ex, Float64Array, freqGridArr);
      const oA = awOut(ex, Float32Array, 4 * 3 * gn);
      try {
        ex.analyze_spectra(allocs[0].ptr, allocs[1].ptr, allocs[2].ptr, allocs[3].ptr,
          winAll[0].length, nFft, fs, gA.ptr, gn, oA.ptr);
        const ov = oA.read();
        const spectraList = []; const transfer = [];
        for (let c = 0; c < 4; c++) {
          const base = c * 3 * gn;
          const re = Float64Array.from(ov.subarray(base, base + gn));
          const im = Float64Array.from(ov.subarray(base + gn, base + 2 * gn));
          const magSq = Float64Array.from(ov.subarray(base + 2 * gn, base + 3 * gn));
          spectraList.push({ re, im, magSq });
          transfer.push(re.buffer, im.buffer, magSq.buffer);
        }
        const telemetry = ashWTelemetry(rawChs, idxLL, idxRR, spectraList, fs, freqGridArr, nFft);
        return { spectraList, telemetry, nFft, preparedFromPreset: Boolean(irParams), outerGreater, transfer };
      } finally {
        allocs.forEach((a) => awFree(ex, a));
        awFree(ex, gA); awFree(ex, oA);
      }
    }
    case "lufs": {
      const { s1, s2 } = computeItuBs1770KWeightingCoeffs(m.fs);
      const cf = new Float64Array([s1.b0, s1.b1, s1.b2, s1.a1, s1.a2, s2.b0, s2.b1, s2.b2, s2.a1, s2.a2]);
      const c0 = m.channels[0];
      const c1 = m.channels[1] || m.channels[0];
      const a0 = awAlloc(ex, Float32Array, c0);
      const a1 = awAlloc(ex, Float32Array, c1);
      const aC = awAlloc(ex, Float64Array, cf);
      let val;
      try { val = ex.lufs(a0.ptr, a1.ptr, c0.length, m.fs, aC.ptr); }
      finally { awFree(ex, a0); awFree(ex, a1); awFree(ex, aC); }
      return { lufs: val };
    }
    case "setGrid": {
      if (m.eis && typeof ex.grid_row_write_ptr === "function") {
        const per = ASH_GRID_AZIMS.length * 2 * ASH_TOTAL_SAMPLES_HRIR;
        for (let k = 0; k < m.eis.length; k++) {
          const ptr = ex.grid_row_write_ptr(m.eis[k]);
          if (ptr) new Float32Array(ex.memory.buffer, ptr, per).set(m.flat.subarray(k * per, (k + 1) * per));
        }
      } else if (typeof ex.grid_write_ptr === "function") {
        const ptr = ex.grid_write_ptr();
        new Float32Array(ex.memory.buffer, ptr, m.flat.length).set(m.flat);
        ex.commit_grid();
      } else {
        const a = awAlloc(ex, Float32Array, m.flat);
        try { ex.set_grid(a.ptr, m.flat.length); } finally { awFree(ex, a); }
      }
      return {};
    }
    case "dfCalibTiles": {
      const partials = []; const transfer = [];
      const oA = awOut(ex, Float32Array, DF_HALF_W);
      try {
        m.tiles.forEach((tile, ti) => {
          ex.df_calib_range(tile.ei, tile.az0, tile.az1, oA.ptr);
          const sumDb = oA.read().slice();
          partials.push({ ei: tile.ei, az0: tile.az0, sumDb, count: (tile.az1 - tile.az0) * 2 });
          transfer.push(sumDb.buffer);
          progress((ti + 1) / Math.max(1, m.tiles.length), "Stage 5/6: Integrated DF calibration (648-dir grid)...");
        });
      } finally { awFree(ex, oA); }
      return { partials, transfer };
    }
    case "setCtfRef": {
      const a = awAlloc(ex, Float32Array, m.values);
      try { ex.set_ctf_ref(a.ptr, m.values.length, m.nCh, m.nSamp); } finally { awFree(ex, a); }
      ashW.ctfRef = { values: m.values, nCh: m.nCh, nSamp: m.nSamp };
      return {};
    }
    case "ctfDbSumDirs": {
      const idxA = awAlloc(ex, Int32Array, m.indices);
      const oA = awOut(ex, Float32Array, DF_HALF_W);
      ex.ctf_db_sum_dirs(idxA.ptr, m.indices.length, oA.ptr);
      const sumDb = oA.read().slice();
      awFree(ex, idxA); awFree(ex, oA);
      return { sumDb, count: m.indices.length * (ashW.ctfRef ? ashW.ctfRef.nCh : 0), transfer: [sumDb.buffer] };
    }
    default:
      throw new Error(`Unknown ASH worker task: ${m.type}`);
  }
}

self.onmessage = async (e) => {
  const m = e.data;
  if (m && m.type === "initWasmModule") {
    if (m.module) ashInitWasm(m.module);
    return;
  }
  const id = m.id;
  const progress = (frac, label) => {
    try { self.postMessage({ id, progress: true, frac, label }); } catch (_) {}
  };
  try {
    const ex = await ashInitWasm();
    if (!ex) throw new Error("ash-core WASM unavailable");
    const res = await ashWHandleWasm(m, progress);
    const { transfer, ...data } = res || {};
    self.postMessage({ id, ok: true, ...data }, transfer || []);
  } catch (err) {
    try { self.postMessage({ id, ok: false, error: String((err && err.stack) || err) }); } catch (_) {}
  }
};
