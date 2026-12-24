#!/usr/bin/env python3
"""Virtual-7.1 upmix gates (experimental, js/upmix71.js):
  1. WASM worklet stage vs WebAudio mirror stage offline-equivalence
     (RMS residual must be <= -80 dB rel, settled-parameter renders).
  2. UI smoke: enable with synthetic test HRTFs -> stage wired, BRIR bypass
     noted in summary, zero pageerrors; disable -> unwired.
Self-contained: spawns its own static server on 8138.
"""
import glob, math, os, subprocess, sys, time
from playwright.sync_api import sync_playwright

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
PORT = 8138
URL = f"http://127.0.0.1:{PORT}/index.html"

RENDER_JS = r"""
async () => {
  const fs = 48000, len = fs, TAPS = 8192;
  // Synthetic BRIR-length IRs @48k: decaying noise + sparse peaks per path.
  const floats = new Float32Array(16 * TAPS);
  let seed0 = 13579;
  const rnd0 = () => { seed0 = (seed0 * 1103515245 + 12345) & 0x7fffffff; return seed0 / 0x40000000 - 1; };
  for (let p = 0; p < 16; p++) {
    const base = p * TAPS;
    for (let k = 0; k < TAPS; k++) floats[base + k] = rnd0() * Math.exp(-k / 1200) * 0.3;
    floats[base + ((p * 131) % 500)] += 0.7;
  }
  const params = window.__upmix71.computeParams(fs, TAPS);
  const mkSrc = (off) => {
    const buf = off.createBuffer(2, len, fs);
    let seed = 246813579;
    const rnd = () => { seed = (seed * 1103515245 + 12345) & 0x7fffffff; return seed / 0x40000000 - 1; };
    for (let c = 0; c < 2; c++) {
      const d = buf.getChannelData(c);
      for (let i = 12000; i < len; i++) d[i] = rnd() * 0.3; // 250 ms settle headroom
    }
    const src = off.createBufferSource();
    src.buffer = buf;
    return src;
  };
  const offM = new OfflineAudioContext(2, len, fs);
  const stageM = window.__upmix71.buildMirrorStage(offM, window.__upmix71.buffersFromFloats(offM, floats, TAPS), params);
  const srcM = mkSrc(offM);
  srcM.connect(stageM.input);
  stageM.output.connect(offM.destination);
  srcM.start(0);
  const mirror = await offM.startRendering();

  let wasmErr = null, wasm = null;
  try {
    const offW = new OfflineAudioContext(2, len, fs);
    const stageW = await window.__upmix71.buildWasmStage(offW, floats, params);
    const srcW = mkSrc(offW);
    srcW.connect(stageW.input);
    stageW.output.connect(offW.destination);
    srcW.start(0);
    wasm = await offW.startRendering();
    stageW.dispose();
  } catch (e) { wasmErr = String(e && e.message || e); }

  const stats = (a, b) => {
    let maxAbs = 0, se = 0, sr = 0;
    const A = a.getChannelData(0), B = b.getChannelData(0);
    const A1 = a.getChannelData(1), B1 = b.getChannelData(1);
    for (let i = 12000; i < len; i++) {
      for (const [x, y] of [[A[i], B[i]], [A1[i], B1[i]]]) {
        maxAbs = Math.max(maxAbs, Math.abs(x - y));
        se += (x - y) ** 2; sr += y ** 2;
      }
    }
    return { maxAbs, relDb: 10 * Math.log10(Math.max(se, 1e-30) / Math.max(sr, 1e-30)) };
  };
  const conv = {};
  for (const a of [-180, -135, -90, -30, 0, 30, 90, 135, 180]) conv[a] = window.__upmix71.signedToAshAzimuth(a);
  return wasm ? { ...stats(mirror, wasm), wasmErr, conv, preampLin: params[80] } : { wasmErr, relDb: null, conv };
}
"""

LOCALIZE_JS = r"""
async () => {
  const fs = 48000, len = 24000, IMP = 12000, TAPS = 256;
  // Asymmetric synthetic HRIRs: ipsilateral ear earlier + louder per speaker.
  const spec = {
    FL: ["L", 10, 1.0, 30, 0.45], FR: ["R", 10, 1.0, 30, 0.45],
    SL: ["L", 8, 1.0, 34, 0.4], SR: ["R", 8, 1.0, 34, 0.4],
    RL: ["L", 12, 0.9, 36, 0.4], RR: ["R", 12, 0.9, 36, 0.4],
  };
  const order = ["FL", "FR", "C", "LFE", "SL", "SR", "RL", "RR"];
  const floats = new Float32Array(16 * TAPS);
  for (const [id, [ipsi, itap, ival, ctap, cval]] of Object.entries(spec)) {
    const s = order.indexOf(id);
    const iEar = ipsi === "L" ? 0 : 1;
    floats[(s * 2 + iEar) * TAPS + itap] = ival;
    floats[(s * 2 + 1 - iEar) * TAPS + ctap] = cval;
  }
  const savedMuted = {};
  for (const id of order) savedMuted[id] = state.upmix71.channels[id].muted;
  const results = {};
  try {
    for (const [id, [ipsi]] of Object.entries(spec)) {
      for (const oid of order) state.upmix71.channels[oid].muted = oid !== id;
      const params = window.__upmix71.computeParams(fs, TAPS);
      const off = new OfflineAudioContext(2, len, fs);
      const stage = window.__upmix71.buildMirrorStage(off, window.__upmix71.buffersFromFloats(off, floats, TAPS), params);
      const buf = off.createBuffer(2, len, fs);
      buf.getChannelData(ipsi === "L" ? 0 : 1)[IMP] = 1.0;
      const src = off.createBufferSource();
      src.buffer = buf;
      src.connect(stage.input);
      stage.output.connect(off.destination);
      src.start(0);
      const rendered = await off.startRendering();
      const meas = (ch) => {
        const d = rendered.getChannelData(ch);
        let pk = 0, pi = -1;
        for (let i = IMP; i < IMP + 160; i++) if (Math.abs(d[i]) > pk) { pk = Math.abs(d[i]); pi = i - IMP; }
        return { pk, pi };
      };
      const L = meas(0), R = meas(1);
      results[id] = ipsi === "L"
        ? { ipsiPk: L.pk, contraPk: R.pk, ipsiAt: L.pi, contraAt: R.pi }
        : { ipsiPk: R.pk, contraPk: L.pk, ipsiAt: R.pi, contraAt: L.pi };
    }
  } finally {
    for (const id of order) state.upmix71.channels[id].muted = savedMuted[id];
  }
  return results;
}
"""

ORACLE_JS = r"""
async () => {
  // E-APO semantics oracle: direct time-domain convolution of the js/upmix71.js
  // routing (window.__upmix71.routingInfo) vs mirror + WASM stage renders.
  const fs = 48000, len = 4096, TAPS = 256;
  const floats = new Float32Array(16 * TAPS);
  let seed0 = 24680;
  const rnd0 = () => { seed0 = (seed0 * 1103515245 + 12345) & 0x7fffffff; return seed0 / 0x40000000 - 1; };
  for (let p = 0; p < 16; p++) {
    const base = p * TAPS;
    for (let k = 0; k < TAPS; k++) floats[base + k] = rnd0() * Math.exp(-k / 300) * 0.3;
    floats[base + ((p * 53) % 180)] += 0.7;
  }
  const cfg = state.upmix71;
  const saved = { mode: cfg.mode, layout: cfg.layout, profile: cfg.profile, sym: cfg.centerSymmetrize, auto: cfg.autoPreampMode, pre: cfg.preampDb };
  const relDbOf = (a, b) => {
    let se = 0, sr = 0;
    for (let c = 0; c < 2; c++) {
      const A = a.getChannelData(c), B = b.getChannelData(c);
      for (let i = 1024; i < len; i++) { const d = A[i] - B[i]; se += d * d; sr += B[i] * B[i]; }
    }
    return 10 * Math.log10(Math.max(se, 1e-30) / Math.max(sr, 1e-30));
  };
  const results = {};
  for (const [mode, slots] of [["upmix71", 2], ["2.0", 2], ["true71", 8], ["true51", 6], ["downmix71", 8]]) {
    cfg.mode = mode; cfg.profile = "exact"; cfg.centerSymmetrize = false;
    cfg.autoPreampMode = "off"; cfg.preampDb = -3.0;
    const params = window.__upmix71.computeParams(fs, TAPS);
    const info = window.__upmix71.routingInfo();
    // Deterministic per-slot noise.
    const ins = [];
    for (let c = 0; c < slots; c++) {
      const arr = new Float32Array(len);
      let sd = 1000 + c * 777;
      for (let i = 0; i < len; i++) { sd = (sd * 1103515245 + 12345) & 0x7fffffff; arr[i] = (sd / 0x40000000 - 1) * 0.35; }
      ins.push(arr);
    }
    // Oracle: routing -> delay -> gain -> direct FIR -> ear sum -> preamp.
    const in8 = Array.from({ length: 8 }, (_, c) => ins[c] || new Float32Array(len));
    const hist = Array.from({ length: 8 }, () => new Float64Array(len));
    const refL = new Float64Array(len), refR = new Float64Array(len);
    for (let t = 0; t < len; t++) {
      for (let s = 0; s < 8; s++) {
        let sig = 0;
        for (let c = 0; c < 8; c++) sig += in8[c][t] * info.matrix[s * 8 + c];
        hist[s][t] = sig * info.gains[s];
      }
      for (let s = 0; s < 8; s++) {
        const dly = Math.round(info.delays[s]);
        for (let ear = 0; ear < 2; ear++) {
          const hb = (s * 2 + ear) * TAPS;
          let sum = 0;
          for (let k = 0; k < TAPS; k++) {
            const idx = t - dly - k;
            if (idx < 0) break;
            sum += hist[s][idx] * floats[hb + k];
          }
          if (ear === 0) refL[t] += sum; else refR[t] += sum;
        }
      }
    }
    const preLin = Math.pow(10, info.preampDb / 20);
    const refBuf = (arr) => { const o = new OfflineAudioContext(2, len, fs); return arr; };
    void refBuf;
    const mkRefCtx = () => {
      const off = new OfflineAudioContext(2, len, fs);
      const b = off.createBuffer(2, len, fs);
      b.getChannelData(0).set(refL.map((v) => v * preLin));
      b.getChannelData(1).set(refR.map((v) => v * preLin));
      const src = off.createBufferSource(); src.buffer = b; src.connect(off.destination); src.start(0);
      return off.startRendering();
    };
    const renderWith = async (off, stage) => {
      const b = off.createBuffer(slots, len, fs);
      for (let c = 0; c < slots; c++) b.getChannelData(c).set(ins[c]);
      const src = off.createBufferSource(); src.buffer = b;
      src.connect(stage.input);
      stage.output.connect(off.destination);
      src.start(0);
      return off.startRendering();
    };
    const ref = await mkRefCtx();
    const offM = new OfflineAudioContext(slots, len, fs);
    const stageM = window.__upmix71.buildMirrorStage(offM, window.__upmix71.buffersFromFloats(offM, floats, TAPS), params);
    const mirror = await renderWith(offM, stageM);
    let wasmRel = null, wasmErr = null;
    try {
      const offW = new OfflineAudioContext(slots, len, fs);
      const stageW = await window.__upmix71.buildWasmStage(offW, floats, params);
      const wasm = await renderWith(offW, stageW);
      wasmRel = relDbOf(wasm, ref);
      stageW.dispose();
    } catch (e) { wasmErr = String(e && e.message || e); }
    results[mode] = { mirrorRelDb: relDbOf(mirror, ref), wasmRelDb: wasmRel, wasmErr };
  }
  Object.assign(cfg, saved);
  return results;
}
"""

CENTER_JS = r"""
async () => {
  // Center asymmetry: L-ear peak tap 10 @1.0, R-ear tap 14 @0.62.
  // Exact profile must preserve the offset; Enhanced must zero it via prep.
  const fs = 48000, len = 4096, TAPS = 512;
  const floats = new Float32Array(16 * TAPS);
  let sd = 555;
  const rnd = () => { sd = (sd * 1103515245 + 12345) & 0x7fffffff; return sd / 0x40000000 - 1; };
  for (let p = 0; p < 16; p++) {
    const base = p * TAPS;
    for (let k = 0; k < TAPS; k++) floats[base + k] = rnd() * Math.exp(-k / 200) * 0.05;
  }
  floats[4 * TAPS + 10] += 1.0;
  floats[5 * TAPS + 14] += 0.62;
  const cfg = state.upmix71;
  const savedMuted = {};
  for (const id of ["FL","FR","C","LFE","SL","SR","RL","RR"]) savedMuted[id] = cfg.channels[id].muted;
  for (const id of Object.keys(savedMuted)) cfg.channels[id].muted = id !== "C";
  cfg.channels.C.gainDb = 0;
  const savedProfile = cfg.profile, savedSym = cfg.centerSymmetrize, savedMode = cfg.mode, savedDec = cfg.decorrelateTail;
  cfg.mode = "upmix71";
  cfg.decorrelateTail = false; // isolate symmetrization from tail diffusion
  const out = {};
  for (const profile of ["exact", "enhanced"]) {
    cfg.profile = profile;
    cfg.centerSymmetrize = profile === "enhanced";
    const prepped = await prepUpmix71IrSet(floats, TAPS, fs, fs, "testcenter");
    const off = new OfflineAudioContext(2, len, fs);
    const params = window.__upmix71.computeParams(fs, TAPS);
    const stage = window.__upmix71.buildMirrorStage(off, window.__upmix71.buffersFromFloats(off, prepped.floats, TAPS), params);
    const b = off.createBuffer(2, len, fs);
    let sd2 = 999;
    for (let c = 0; c < 2; c++) {
      const d = b.getChannelData(c);
      for (let i = 0; i < len; i++) { sd2 = (sd2 * 1103515245 + 12345) & 0x7fffffff; d[i] = (sd2 / 0x40000000 - 1) * 0.3; }
    }
    const src = off.createBufferSource(); src.buffer = b;
    src.connect(stage.input); stage.output.connect(off.destination); src.start(0);
    const rendered = await off.startRendering();
    const meas = (ch) => {
      const d = rendered.getChannelData(ch);
      let e = 0, pk = 0, pi = -1;
      for (let i = 0; i < len; i++) { e += d[i] * d[i]; const a = Math.abs(d[i]); if (a > pk) { pk = a; pi = i; } }
      return { e, pi };
    };
    const L = meas(0), R = meas(1);
    out[profile] = { ildDb: 10 * Math.log10(Math.max(L.e, 1e-30) / Math.max(R.e, 1e-30)), itdSamp: L.pi - R.pi };
  }
  for (const id of Object.keys(savedMuted)) cfg.channels[id].muted = savedMuted[id];
  cfg.profile = savedProfile; cfg.centerSymmetrize = savedSym; cfg.mode = savedMode; cfg.decorrelateTail = savedDec;
  return out;
}
"""

FRONT_JS = r"""
async () => {
  // Fronts-direct slider: synthetic set with known direct peaks (FL tap 40
  // narrow, FR tap 40 wide, C L tap 30 / R tap 34 asymmetric) + noise tails.
  const fs = 48000, TAPS = 4096;
  const floats = new Float32Array(16 * TAPS);
  let sd = 777;
  const rnd = () => { sd = (sd * 1103515245 + 12345) & 0x7fffffff; return sd / 0x40000000 - 1; };
  for (let p = 0; p < 16; p++) {
    const base = p * TAPS;
    for (let k = 0; k < TAPS; k++) floats[base + k] = rnd() * Math.exp(-k / 800) * 0.08;
  }
  const burst = (p, at, width, amp) => {
    for (let i = -width; i <= width; i++) floats[p * TAPS + at + i] += amp * Math.cos(Math.PI * i / (2 * width)) ** 2;
  };
  burst(0, 40, 6, 1.0); burst(1, 44, 6, 0.5);
  burst(2, 40, 10, 0.5); burst(3, 40, 10, 1.0);
  burst(4, 30, 5, 1.0); burst(5, 34, 5, 0.62);
  burst(8, 40, 6, 1.0); burst(9, 44, 6, 0.5); // SL (must be untouched)
  const cfg = state.upmix71;
  cfg.decorrelateTail = false; // isolate front-direct from tail diffusion
  const saved = { fd: cfg.frontDirectDb, profile: cfg.profile, sym: cfg.centerSymmetrize };
  const drOf = (arr, p) => {
    const seg = arr.subarray(p * TAPS, (p + 1) * TAPS);
    const win = window.__upmix71.measureDirectWindow(Float64Array.from(seg, (v) => Math.abs(v)), Math.round(0.010 * fs));
    let ew = 0, et = 0;
    for (let i = 0; i < seg.length; i++) { et += seg[i] * seg[i]; if (i >= win.lo && i <= win.hi) ew += seg[i] * seg[i]; }
    return { ratio: et > 0 ? ew / et : 0, win };
  };
  const out = {};
  for (const [label, db] of [["zero", 0], ["minus6", -6]]) {
    cfg.frontDirectDb = db; cfg.profile = "enhanced"; cfg.centerSymmetrize = true;
    const prepped = await prepUpmix71IrSet(floats, TAPS, fs, fs, "testfd");
    let maxDiff = 0;
    if (db === 0) {
      // Identity modulo center symmetrization: compare non-center paths.
      for (const p of [0, 1, 2, 3, 8, 9]) {
        const a = prepped.floats.subarray(p * TAPS, (p + 1) * TAPS), b = floats.subarray(p * TAPS, (p + 1) * TAPS);
        for (let i = 0; i < TAPS; i++) maxDiff = Math.max(maxDiff, Math.abs(a[i] - b[i]));
      }
    }
    let eL = 0, eR = 0;
    const CL = prepped.floats.subarray(4 * TAPS, 5 * TAPS), CR = prepped.floats.subarray(5 * TAPS, 6 * TAPS);
    for (let i = 0; i < TAPS; i++) { eL += CL[i] * CL[i]; eR += CR[i] * CR[i]; }
    out[label] = {
      maxDiffNonCenter: db === 0 ? maxDiff : null,
      drFL: drOf(prepped.floats, 0).ratio, drFRcont: drOf(prepped.floats, 3).ratio,
      drSL: drOf(prepped.floats, 8).ratio,
      centerIldDb: 10 * Math.log10(Math.max(eL, 1e-30) / Math.max(eR, 1e-30)),
      winFL: drOf(floats, 0).win, winFRcont: drOf(floats, 3).win,
    };
  }
  cfg.frontDirectDb = saved.fd; cfg.profile = saved.profile; cfg.centerSymmetrize = saved.sym; cfg.decorrelateTail = true;
  return out;
}
"""

DECORRELATE_JS = r"""
async () => {
  // FL pair with IDENTICAL tails (fully correlated) + distinct direct peaks.
  // Enhanced+decorrelate: samples before measured boundary unchanged, tail
  // lag-0 correlation collapses, tail energy preserved. Exact: untouched.
  const fs = 48000, TAPS = 16384;
  const floats = new Float32Array(16 * TAPS);
  let sd = 24601;
  const rnd = () => { sd = (sd * 1103515245 + 12345) & 0x7fffffff; return sd / 0x40000000 - 1; };
  const tail = new Float32Array(TAPS);
  for (let k = 0; k < TAPS; k++) tail[k] = rnd() * Math.exp(-k / 3000) * 0.2;
  for (const p of [0, 1]) {
    floats.set(tail, p * TAPS);
  }
  floats[0 * TAPS + 40] += 1.0;
  floats[1 * TAPS + 52] += 0.62;
  const cfg = state.upmix71;
  const saved = { profile: cfg.profile, sym: cfg.centerSymmetrize, fd: cfg.frontDirectDb, dec: cfg.decorrelateTail };
  const boundary = window.__upmix71.measureTailBoundary(floats.subarray(0, TAPS), fs);
  const run = async (profile, dec) => {
    cfg.profile = profile; cfg.centerSymmetrize = false; cfg.frontDirectDb = 0; cfg.decorrelateTail = dec;
    const prepped = await prepUpmix71IrSet(floats, TAPS, fs, fs, "testdec");
    const L = prepped.floats.subarray(0, TAPS), R = prepped.floats.subarray(TAPS, 2 * TAPS);
    let maxPreDiff = 0;
    for (let i = 0; i < boundary; i++) maxPreDiff = Math.max(maxPreDiff, Math.abs(L[i] - floats[i]), Math.abs(R[i] - floats[TAPS + i]));
    let c = 0, eL = 0, eR = 0;
    const s0 = boundary + Math.round(0.005 * fs);
    for (let i = s0; i < TAPS; i++) { c += L[i] * R[i]; eL += L[i] * L[i]; eR += R[i] * R[i]; }
    let eTail0 = 0;
    for (let i = s0; i < TAPS; i++) eTail0 += floats[i] * floats[i];
    return { maxPreDiff, tailCorr: c / Math.max(Math.sqrt(eL * eR), 1e-30), tailEnergyRatio: (eL + eR) / Math.max(2 * eTail0, 1e-30) };
  };
  const out = {
    boundary,
    off: await run("enhanced", false),
    on: await run("enhanced", true),
    exact: await run("exact", true),
  };
  cfg.profile = saved.profile; cfg.centerSymmetrize = saved.sym; cfg.frontDirectDb = saved.fd; cfg.decorrelateTail = saved.dec;
  return out;
}
"""

BLEND_JS = r"""
async () => {
  // Main pair peaks L@100 R@112; neighbor pair peaks L@104 R@118 (shifted).
  // Blend w=0.4 must keep main ITD (peak diff 12) and per-ear energy.
  const TAPS = 2048, fs = 48000;
  const mk = (pkL, pkR, amp) => {
    const L = new Float32Array(TAPS), R = new Float32Array(TAPS);
    for (let k = 0; k < TAPS; k++) { const e = Math.exp(-k / 300); L[k] = 0.05 * Math.sin(k) * e; R[k] = 0.05 * Math.cos(k * 0.7) * e; }
    L[pkL] += amp; R[pkR] += amp * 0.7;
    return [L, R];
  };
  const main = mk(100, 112, 1.0);
  const neigh = mk(104, 118, 0.9);
  const out = window.__upmix71.blendNeighborPair(main, neigh, 0.4, fs);
  const peakOf = (a) => { let p = 0, v = -1; for (let i = 0; i < 480; i++) { const x = Math.abs(a[i]); if (x > v) { v = x; p = i; } } return p; };
  const energy = (a) => { let e = 0; for (const v of a) e += v * v; return e; };
  return {
    pkL: peakOf(out[0]), pkR: peakOf(out[1]),
    eRatioL: energy(out[0]) / energy(main[0]), eRatioR: energy(out[1]) / energy(main[1]),
  };
}
"""

COLLAPSE_EFF_JS = r"""
async () => {
  const fs = 48000, len = 16384, settle = 4096, TAPS = 1024;
  const floats = new Float32Array(16 * TAPS);
  let sd = 112233;
  const rnd = () => { sd = (sd * 1103515245 + 12345) & 0x7fffffff; return sd / 0x40000000 - 1; };
  for (let p = 0; p < 16; p++) {
    const base = p * TAPS;
    for (let k = 0; k < TAPS; k++) floats[base + k] = rnd() * Math.exp(-k / 350) * 0.3;
    floats[base + ((p * 71) % 240)] += 0.75;
  }
  const cfg = state.upmix71;
  const saved = JSON.parse(JSON.stringify({
    mode: cfg.mode, layout: cfg.layout, profile: cfg.profile, sym: cfg.centerSymmetrize,
    fd: cfg.frontDirectDb, dec: cfg.decorrelateTail, eff: cfg.efficientCore, coll: cfg.collapsePaths,
    auto: cfg.autoPreampMode, pre: cfg.preampDb, calib: cfg.calibDelays, channels: cfg.channels,
    side: cfg.sideDelaySamples, rear: cfg.rearDelaySamples
  }));
  const restore = () => {
    cfg.mode = saved.mode; cfg.layout = saved.layout; cfg.profile = saved.profile;
    cfg.centerSymmetrize = saved.sym; cfg.frontDirectDb = saved.fd; cfg.decorrelateTail = saved.dec;
    cfg.efficientCore = saved.eff; cfg.collapsePaths = saved.coll; cfg.autoPreampMode = saved.auto;
    cfg.preampDb = saved.pre; cfg.calibDelays = saved.calib; cfg.channels = JSON.parse(JSON.stringify(saved.channels));
    cfg.sideDelaySamples = saved.side; cfg.rearDelaySamples = saved.rear;
  };
  cfg.mode = "upmix71"; cfg.profile = "enhanced"; cfg.centerSymmetrize = false;
  cfg.frontDirectDb = 0; cfg.decorrelateTail = false; cfg.efficientCore = false; cfg.collapsePaths = true;
  cfg.autoPreampMode = "off"; cfg.preampDb = -3.0;
  cfg.calibDelays = [0, 0.4, 0.2, 0, 1.5, 2.25, 3.75, 4.5];
  cfg.sideDelaySamples = 7; cfg.rearDelaySamples = 11;
  cfg.channels.FL.gainDb = -2.0; cfg.channels.SL.gainDb = 1.5;
  const mkIns = () => {
    const ins = [];
    for (let c = 0; c < 2; c++) {
      const arr = new Float32Array(len);
      let s2 = 5000 + c * 131;
      for (let i = 0; i < len; i++) { s2 = (s2 * 1103515245 + 12345) & 0x7fffffff; arr[i] = (s2 / 0x40000000 - 1) * 0.35; }
      ins.push(arr);
    }
    return ins;
  };
  const relDbShift = (a, b, shift = 0) => {
    let se = 0, sr = 0;
    for (let c = 0; c < 2; c++) {
      const A = a.getChannelData(c), B = b.getChannelData(c);
      for (let i = settle; i < len; i++) {
        const j = i - shift;
        if (j < 0) continue;
        const d = A[i] - B[j]; se += d * d; sr += B[j] * B[j];
      }
    }
    return 10 * Math.log10(Math.max(se, 1e-30) / Math.max(sr, 1e-30));
  };
  const render = async (stage) => {
    const off = stage.ctx;
    const ins = mkIns();
    const b = off.createBuffer(2, len, fs);
    b.getChannelData(0).set(ins[0]); b.getChannelData(1).set(ins[1]);
    const src = off.createBufferSource(); src.buffer = b;
    src.connect(stage.input); stage.output.connect(off.destination); src.start(0);
    return off.startRendering();
  };
  const params = window.__upmix71.computeParams(fs, TAPS);
  const offExpM = new OfflineAudioContext(2, len, fs);
  const expanded = await render(window.__upmix71.buildMirrorStage(offExpM, window.__upmix71.buffersFromFloats(offExpM, floats, TAPS), params));
  const collapsedInfo = window.__upmix71.getStageRenderData({ floats, taps: TAPS, rate: fs, key: "test-collapse" });
  const offColM = new OfflineAudioContext(2, len, fs);
  const collapsedMirror = await render(window.__upmix71.buildMirrorStage(offColM, window.__upmix71.buffersFromFloats(offColM, collapsedInfo.floats, collapsedInfo.taps), collapsedInfo.params));
  let collapsedWasmRel = null, collapsedWasmErr = null;
  try {
    const offColW = new OfflineAudioContext(2, len, fs);
    const st = await window.__upmix71.buildWasmStage(offColW, collapsedInfo.floats, collapsedInfo.params, { variant: "128" });
    collapsedWasmRel = relDbShift(await render(st), expanded);
    st.dispose();
  } catch (e) { collapsedWasmErr = String(e && e.message || e); }
  let efficientRel = null, efficientErr = null, efficientVariant = null, efficientPartition = null;
  try {
    const offEff = new OfflineAudioContext(2, len, fs);
    const st = await window.__upmix71.buildWasmStage(offEff, floats, params, { variant: "512" });
    efficientVariant = st.variant; efficientPartition = st.partition;
    const eff = await render(st);
    // 128-sample worklet quanta complete a 512 block two quanta late in
    // timeline terms: constant delay = partition - quantum = 384 samples.
    efficientRel = relDbShift(eff, expanded, 384);
    st.dispose();
  } catch (e) { efficientErr = String(e && e.message || e); }
  restore();

  // Calibration on synthetic known peaks.
  const calFloats = new Float32Array(16 * 1024);
  const desired = [50, 54, 46, 0, 44, 58, 52, 56];
  const ipsiEar = [0, 1, -1, 0, 0, 1, 0, 1];
  for (let s = 0; s < 8; s++) {
    for (let ear = 0; ear < 2; ear++) {
      const base = (s * 2 + ear) * 1024;
      let local = 9000 + s * 100 + ear;
      for (let k = 0; k < 1024; k++) { local = (local * 1103515245 + 12345) & 0x7fffffff; calFloats[base + k] = ((local / 0x40000000) - 1) * Math.exp(-k / 250) * 0.02; }
      const pk = ipsiEar[s] === -1 ? 46 : desired[s];
      calFloats[base + pk] += (ipsiEar[s] === -1 || ipsiEar[s] === ear) ? 1.0 : 0.35;
    }
  }
  const calib = window.__upmix71.computeCalibTrims({ floats: calFloats, taps: 1024, rate: fs });
  const aligned = [0, 1, 2, 4, 5, 6, 7].map((s) => calib.peaks[s] + calib.trims[s]);
  const spread = Math.max(...aligned) - Math.min(...aligned);

  // Layout presets (restores afterwards).
  const presetOk = window.__upmix71.applyLayoutPreset("wide");
  const presetState = {
    ok: presetOk, mode: cfg.mode,
    fl: cfg.channels.FL.azimuthDeg, fr: cfg.channels.FR.azimuthDeg,
    lfeMuted: cfg.channels.LFE.muted, elev: cfg.channels.C.elevationDeg,
    selectValue: document.getElementById("upmix71LayoutPresetSelect")?.value
  };
  const tslikeOk = window.__upmix71.applyLayoutPreset("tslike");
  const tslikeState = {
    ok: tslikeOk, mode: cfg.mode, method: cfg.method, profile: cfg.profile,
    fd: cfg.frontDirectDb, cd: cfg.centerDirectDb, decor: cfg.decorrelateTail,
    slGain: cfg.channels.SL.gainDb, rrGain: cfg.channels.RR.gainDb, cGain: cfg.channels.C.gainDb,
    selectValue: document.getElementById("upmix71LayoutPresetSelect")?.value
  };
  const refOk = window.__upmix71.applyLayoutPreset("reference");
  const refState = {
    ok: refOk, method: cfg.method, fd: cfg.frontDirectDb, cd: cfg.centerDirectDb,
    slGain: cfg.channels.SL.gainDb,
    selectValue: document.getElementById("upmix71LayoutPresetSelect")?.value
  };
  restore();
  syncUpmix71PanelFromState();
  return {
    collapsed: collapsedInfo.collapsed,
    collapsedTaps: collapsedInfo.taps,
    collapsedMirrorRelDb: relDbShift(collapsedMirror, expanded),
    collapsedWasmRelDb: collapsedWasmRel,
    collapsedWasmErr,
    efficientRelDb: efficientRel,
    efficientErr,
    efficientVariant,
    efficientPartition,
    calibPeaks: Array.from(calib.peaks),
    calibTrims: Array.from(calib.trims),
    calibSpread: spread,
    preset: presetState,
    tslike: tslikeState,
    referenceReset: refState
  };
}
"""

CENTER_DIRECT_JS = r"""
async () => {
  // Center pull-back: only C direct energy drops; FL/FR bit-identical;
  // enhanced center ILD stays 0; Exact ignores the control entirely.
  const fs = 48000, TAPS = 4096;
  const floats = new Float32Array(16 * TAPS);
  let sd = 5150;
  const rnd = () => { sd = (sd * 1103515245 + 12345) & 0x7fffffff; return sd / 0x40000000 - 1; };
  for (let p = 0; p < 16; p++) {
    const base = p * TAPS;
    for (let k = 0; k < TAPS; k++) floats[base + k] = rnd() * Math.exp(-k / 800) * 0.08;
  }
  const burst = (p, at, width, amp) => {
    for (let i = -width; i <= width; i++) floats[p * TAPS + at + i] += amp * Math.cos(Math.PI * i / (2 * width)) ** 2;
  };
  burst(0, 40, 6, 1.0); burst(1, 44, 6, 0.5);
  burst(2, 40, 10, 0.5); burst(3, 40, 10, 1.0);
  burst(4, 30, 5, 1.0); burst(5, 34, 5, 0.62);
  const cfg = state.upmix71;
  const saved = { fd: cfg.frontDirectDb, cd: cfg.centerDirectDb, profile: cfg.profile, sym: cfg.centerSymmetrize, dec: cfg.decorrelateTail };
  const drC = (arr) => {
    let out = [];
    for (const p of [4, 5]) {
      const seg = arr.subarray(p * TAPS, (p + 1) * TAPS);
      const win = window.__upmix71.measureDirectWindow(Float64Array.from(seg, (v) => Math.abs(v)), Math.round(0.010 * fs));
      let ew = 0, et = 0;
      for (let i = 0; i < seg.length; i++) { et += seg[i] * seg[i]; if (i >= win.lo && i <= win.hi) ew += seg[i] * seg[i]; }
      out.push(et > 0 ? ew / et : 0);
    }
    return out;
  };
  const run = async (profile, cd) => {
    cfg.profile = profile; cfg.centerSymmetrize = profile === "enhanced";
    cfg.frontDirectDb = 0; cfg.decorrelateTail = false; cfg.centerDirectDb = cd;
    return (await prepUpmix71IrSet(floats, TAPS, fs, fs, "testcd")).floats;
  };
  const enh0 = await run("enhanced", 0);
  const enh6 = await run("enhanced", -6);
  const exact0 = await run("exact", 0);
  const exact6 = await run("exact", -6);
  let flFrMaxDiff = 0, exactMaxDiff = 0;
  for (let p = 0; p < 4; p++) for (let i = 0; i < TAPS; i++) flFrMaxDiff = Math.max(flFrMaxDiff, Math.abs(enh0[p * TAPS + i] - enh6[p * TAPS + i]));
  for (let i = 0; i < 16 * TAPS; i++) exactMaxDiff = Math.max(exactMaxDiff, Math.abs(exact0[i] - exact6[i]));
  let eL = 0, eR = 0;
  for (let i = 0; i < TAPS; i++) { eL += enh6[4 * TAPS + i] ** 2; eR += enh6[5 * TAPS + i] ** 2; }
  const out = {
    drC0: drC(enh0), drC6: drC(enh6), flFrMaxDiff, exactMaxDiff,
    centerIldDb: 10 * Math.log10(Math.max(eL, 1e-30) / Math.max(eR, 1e-30))
  };
  cfg.frontDirectDb = saved.fd; cfg.centerDirectDb = saved.cd; cfg.profile = saved.profile;
  cfg.centerSymmetrize = saved.sym; cfg.decorrelateTail = saved.dec;
  return out;
}
"""

LFE_JS = r"""
async () => {
  const fs = 48000, len = 16384, settle = 4096, TAPS = 1024;
  const floats = new Float32Array(16 * TAPS);
  let sd = 741852;
  const rnd = () => { sd = (sd * 1103515245 + 12345) & 0x7fffffff; return sd / 0x40000000 - 1; };
  for (let p = 0; p < 16; p++) {
    const base = p * TAPS;
    for (let k = 0; k < TAPS; k++) floats[base + k] = rnd() * Math.exp(-k / 350) * 0.3;
    floats[base + ((p * 61) % 240)] += 0.75;
  }
  const cfg = state.upmix71;
  const saved = JSON.parse(JSON.stringify({
    mode: cfg.mode, layout: cfg.layout, profile: cfg.profile, sym: cfg.centerSymmetrize,
    fd: cfg.frontDirectDb, cd: cfg.centerDirectDb, dec: cfg.decorrelateTail, eff: cfg.efficientCore,
    coll: cfg.collapsePaths, auto: cfg.autoPreampMode, pre: cfg.preampDb, calib: cfg.calibDelays,
    channels: cfg.channels, side: cfg.sideDelaySamples, rear: cfg.rearDelaySamples, method: cfg.method
  }));
  const restore = () => {
    cfg.mode = saved.mode; cfg.layout = saved.layout; cfg.profile = saved.profile;
    cfg.centerSymmetrize = saved.sym; cfg.frontDirectDb = saved.fd; cfg.centerDirectDb = saved.cd;
    cfg.decorrelateTail = saved.dec; cfg.efficientCore = saved.eff; cfg.collapsePaths = saved.coll;
    cfg.autoPreampMode = saved.auto; cfg.preampDb = saved.pre; cfg.calibDelays = saved.calib;
    cfg.channels = JSON.parse(JSON.stringify(saved.channels));
    cfg.sideDelaySamples = saved.side; cfg.rearDelaySamples = saved.rear; cfg.method = saved.method;
  };
  const resetCh = () => {
    for (const id of ["FL","FR","C","LFE","SL","SR","RL","RR"]) {
      cfg.channels[id].gainDb = 0; cfg.channels[id].muted = false; cfg.channels[id].elevationDeg = 0;
    }
    cfg.channels.FL.azimuthDeg = -30; cfg.channels.FR.azimuthDeg = 30;
    cfg.channels.SL.azimuthDeg = -90; cfg.channels.SR.azimuthDeg = 90;
    cfg.channels.RL.azimuthDeg = -135; cfg.channels.RR.azimuthDeg = 135;
    cfg.channels.C.azimuthDeg = 0; cfg.channels.LFE.azimuthDeg = 0;
    cfg.calibDelays = [0,0,0,0,0,0,0,0];
  };
  cfg.mode = "upmix71"; cfg.method = "B"; cfg.profile = "enhanced"; cfg.centerSymmetrize = true;
  cfg.frontDirectDb = 0; cfg.centerDirectDb = 0; cfg.decorrelateTail = false;
  cfg.autoPreampMode = "off"; cfg.preampDb = -3.0;
  resetCh();
  const rEnhUpmix = window.__upmix71.routingInfo();
  cfg.profile = "exact";
  const rExactUpmix = window.__upmix71.routingInfo();
  cfg.profile = "enhanced"; cfg.mode = "true71";
  const rTrueOn = window.__upmix71.routingInfo();
  cfg.channels.LFE.muted = true;
  const rTrueMuted = window.__upmix71.routingInfo();
  cfg.channels.LFE.muted = false; cfg.mode = "upmix71";
  // Panel enablement by profile.
  cfg.profile = "enhanced"; syncUpmix71PanelFromState();
  const panelEnh = { gainDis: document.getElementById("upmix71Gain_LFE").disabled, muteDis: document.querySelector('.upmix71MuteBtn[data-spk="LFE"]').disabled };
  cfg.profile = "exact"; syncUpmix71PanelFromState();
  const panelExact = { gainDis: document.getElementById("upmix71Gain_LFE").disabled, muteDis: document.querySelector('.upmix71MuteBtn[data-spk="LFE"]').disabled };
  cfg.profile = "enhanced";
  const params = window.__upmix71.computeParams(fs, TAPS);
  const mkIns = () => {
    const ins = [];
    for (let c = 0; c < 2; c++) {
      const arr = new Float32Array(len);
      let s2 = 9000 + c * 173;
      for (let i = 0; i < len; i++) { s2 = (s2 * 1103515245 + 12345) & 0x7fffffff; arr[i] = (s2 / 0x40000000 - 1) * 0.35; }
      ins.push(arr);
    }
    return ins;
  };
  const relDbOf = (a, b) => {
    let se = 0, sr = 0;
    for (let c = 0; c < 2; c++) {
      const A = a.getChannelData(c), B = b.getChannelData(c);
      for (let i = settle; i < len; i++) { const d = A[i] - B[i]; se += d * d; sr += B[i] * B[i]; }
    }
    return 10 * Math.log10(Math.max(se, 1e-30) / Math.max(sr, 1e-30));
  };
  const render = async (stage) => {
    const off = stage.ctx;
    const ins = mkIns();
    const b = off.createBuffer(2, len, fs);
    b.getChannelData(0).set(ins[0]); b.getChannelData(1).set(ins[1]);
    const src = off.createBufferSource(); src.buffer = b;
    src.connect(stage.input); stage.output.connect(off.destination); src.start(0);
    return off.startRendering();
  };
  const offExp = new OfflineAudioContext(2, len, fs);
  const expanded = await render(window.__upmix71.buildMirrorStage(offExp, window.__upmix71.buffersFromFloats(offExp, floats, TAPS), params));
  const collapsedInfo = window.__upmix71.getStageRenderData({ floats, taps: TAPS, rate: fs, key: "test-lfe" });
  const offCol = new OfflineAudioContext(2, len, fs);
  const collapsed = await render(window.__upmix71.buildMirrorStage(offCol, window.__upmix71.buffersFromFloats(offCol, collapsedInfo.floats, collapsedInfo.taps), collapsedInfo.params));
  let wasmRel = null, wasmErr = null;
  try {
    const offW = new OfflineAudioContext(2, len, fs);
    const st = await window.__upmix71.buildWasmStage(offW, floats, params, { variant: "128" });
    wasmRel = relDbOf(await render(st), expanded);
    st.dispose();
  } catch (e) { wasmErr = String(e && e.message || e); }
  const out = {
    enhUpmixRow3: [rEnhUpmix.matrix[24], rEnhUpmix.matrix[25]],
    enhUpmixGain3: rEnhUpmix.gains[3],
    exactUpmixRow3Zero: rExactUpmix.matrix.slice(24, 32).every((v) => v === 0),
    exactUpmixGain3: rExactUpmix.gains[3],
    trueOnCrowSlot3: rTrueOn.matrix[2 * 8 + 3],
    trueOnLfeRowSlot3: rTrueOn.matrix[3 * 8 + 3],
    trueMutedCrowSlot3: rTrueMuted.matrix[2 * 8 + 3],
    panelEnh, panelExact,
    collapsedRelDb: relDbOf(collapsed, expanded),
    wasmRelDb: wasmRel, wasmErr
  };
  restore();
  syncUpmix71PanelFromState();
  return out;
}
"""

UI_JS = r"""
async () => {
  const floats = new Float32Array(16 * 256);
  for (let s = 0; s < 8; s++) for (let e = 0; e < 2; e++) {
    const base = (s * 2 + e) * 256;
    floats[base + ((s * 7 + e * 3) % 40) + 8] = 0.7 - 0.08 * e - 0.02 * s;
  }
  window.__upmix71.setTestHrirs(floats);
  // Realtime-audio probe: deterministic sine into the DSP bus, RMS sampled at
  // the post-output analyser (catches wiring severances the flag checks miss).
  // Meter analysers are tap-gated while paused (round 4), so playback must
  // be running for the tap to be connected.
  if (audioEngine.trackLoaded && audioEl.paused) toggleAudioPlayPause();
  await new Promise(r => setTimeout(r, 600));
  const probeRms = async (label) => {
    const ctx = audioEngine.ctx;
    await ctx.resume();
    const buf = ctx.createBuffer(2, ctx.sampleRate, ctx.sampleRate);
    for (let c = 0; c < 2; c++) {
      const d = buf.getChannelData(c);
      for (let i = 0; i < d.length; i++) d[i] = 0.5 * Math.sin(2 * Math.PI * 440 * i / ctx.sampleRate);
    }
    const src = ctx.createBufferSource();
    src.buffer = buf; src.loop = true;
    src.connect(audioEngine.dspInputBus);
    src.start();
    await new Promise(r => setTimeout(r, 700));
    const ab = new Float32Array(audioEngine.analyserL.fftSize);
    audioEngine.analyserL.getFloatTimeDomainData(ab);
    let se = 0;
    for (const v of ab) se += v * v;
    src.stop();
    try { src.disconnect(); } catch (_) {}
    return { label, rms: Math.sqrt(se / ab.length) };
  };
  document.getElementById("upmix71EnableBtn").click();
  await new Promise(r => setTimeout(r, 2500));
  const on = {
    enabled: state.upmix71.enabled,
    info: window.__upmix71.stageInfo(),
    summary: document.getElementById("audioDspChainSummary")?.textContent || "",
    status: document.getElementById("upmix71StatusLine")?.textContent || "",
    rows: document.querySelectorAll("#upmix71ChannelRowsL tr, #upmix71ChannelRowsR tr").length,
  };
  const onProbe = await probeRms("on");
  document.getElementById("upmix71EnableBtn").click();
  await new Promise(r => setTimeout(r, 1200));
  const off = {
    enabled: state.upmix71.enabled,
    info: window.__upmix71.stageInfo(),
  };
  const offProbe = await probeRms("off");
  // Mirror backend through the same realtime wiring.
  window.__forceWebAudioEngine = true;
  document.getElementById("upmix71EnableBtn").click();
  await new Promise(r => setTimeout(r, 2500));
  const mirrorInfo = window.__upmix71.stageInfo();
  const mirrorProbe = await probeRms("mirror");
  document.getElementById("upmix71EnableBtn").click();
  await new Promise(r => setTimeout(r, 800));
  window.__forceWebAudioEngine = false;
  // Room-BRIR mode: 4096-tap synthetic set through the partitioned WASM engine.
  const BTAPS = 4096;
  const bfloats = new Float32Array(16 * BTAPS);
  let seedB = 97531;
  const rndB = () => { seedB = (seedB * 1103515245 + 12345) & 0x7fffffff; return seedB / 0x40000000 - 1; };
  for (let p = 0; p < 16; p++) {
    const base = p * BTAPS;
    for (let k = 0; k < BTAPS; k++) bfloats[base + k] = rndB() * Math.exp(-k / 900) * 0.3;
    bfloats[base + 40 + (p * 17) % 300] += 0.7;
  }
  window.__upmix71.setTestBrirSet(bfloats, 48000);
  const srcSel = document.getElementById("upmix71SourceSelect");
  srcSel.value = "brir";
  srcSel.dispatchEvent(new Event("change", { bubbles: true }));
  await new Promise(r => setTimeout(r, 400));
  document.getElementById("upmix71EnableBtn").click();
  await new Promise(r => setTimeout(r, 3000));
  const brirInfo = window.__upmix71.stageInfo();
  const brirProbe = await probeRms("brir");
  // DF graph: surround ON must fold the set aggregate into the final curves.
  const aggInfo = window.__upmix71.aggregateInfo();
  const dfCurveOn = !!state.computed.surroundDf?.avg;
  const dfLegendBtn = document.querySelector('[data-curve="surroundDf"]');
  dfLegendBtn?.click();
  const dfToggledOff = state.visibleCurves.surroundDf === false;
  dfLegendBtn?.click();
  const dfToggledBackOn = state.visibleCurves.surroundDf === true;
  const finalOn = Array.from(state.computed.finalL);
  const sumBadgeOn = document.getElementById("sumSurroundBadge")?.textContent;
  document.getElementById("upmix71EnableBtn").click();
  await new Promise(r => setTimeout(r, 1000));
  const finalOff = Array.from(state.computed.finalL);
  let dfMaxDiffDb = 0;
  for (let i = 0; i < finalOn.length; i++) dfMaxDiffDb = Math.max(dfMaxDiffDb, Math.abs(finalOn[i] - finalOff[i]));
  const dfGraph = { aggInfo, maxDiffDb: dfMaxDiffDb, sumBadgeOn, dfCurveOn, dfToggledOff, dfToggledBackOn, dfCurveOff: !!state.computed.surroundDf };
  // Layout dropdown through the real DOM path (input fires before change;
  // regression: sync-on-input used to reset the select before it was read).
  const presetSel = document.getElementById("upmix71LayoutPresetSelect");
  const pickPreset = async (v) => {
    presetSel.value = v;
    presetSel.dispatchEvent(new Event("input", { bubbles: true }));
    presetSel.dispatchEvent(new Event("change", { bubbles: true }));
    await new Promise(r => setTimeout(r, 300));
    return { sel: presetSel.value, method: state.upmix71.method, fd: state.upmix71.frontDirectDb, sl: state.upmix71.channels.SL.gainDb };
  };
  const presetDomTslike = await pickPreset("tslike");
  const presetDomRef = await pickPreset("reference");
  // Gain edit after a preset must NOT re-apply the preset (toast/reset bug).
  await pickPreset("tslike");
  const slGainEl = document.getElementById("upmix71Gain_SL");
  slGainEl.value = "-4";
  slGainEl.dispatchEvent(new Event("input", { bubbles: true }));
  await new Promise(r => setTimeout(r, 300));
  const presetDomGainEdit = { sl: state.upmix71.channels.SL.gainDb, sel: presetSel.value, method: state.upmix71.method };
  await pickPreset("reference");
  const presetDom = { tslike: presetDomTslike, reference: presetDomRef, gainEdit: presetDomGainEdit };
  // Prep gate: with nothing prepared, ON must fail fast with ZERO synthesis
  // or grid-build calls (toggling never triggers generation).
  window.__upmix71.setPrepBlocked(true);
  upmix71TestHrirs = null; upmix71GridCache = null; upmix71FloatCache = null; upmix71IrCache = null;
  upmix71BrirSetData = null; state.upmix71.source = "hrir"; state.upmix71.brirSetMeta = null;
  let synthCalls = 0, gridCalls = 0;
  const origSynth = synthesizeAsh4chBrir, origGrid = buildAshHrirGridDataset;
  synthesizeAsh4chBrir = async (...a) => { synthCalls++; return origSynth(...a); };
  buildAshHrirGridDataset = async (...a) => { gridCalls++; return origGrid(...a); };
  document.getElementById("upmix71EnableBtn").click();
  await new Promise(r => setTimeout(r, 1500));
  const gate = { enabled: state.upmix71.enabled, synthCalls, gridCalls };
  synthesizeAsh4chBrir = origSynth; buildAshHrirGridDataset = origGrid;
  window.__upmix71.setPrepBlocked(false);
  return { on, off, onProbe, offProbe, mirrorInfo, mirrorProbe, brirInfo, brirProbe, gate, dfGraph, presetDom };
}
"""

def main():
    server = subprocess.Popen(
        [sys.executable, "-m", "http.server", str(PORT), "--bind", "127.0.0.1"],
        cwd=ROOT, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    errors = []
    try:
        time.sleep(1.0)
        with sync_playwright() as p:
            browser = p.chromium.launch(headless=True, args=[
                "--use-fake-device-for-media-stream",
                "--use-fake-ui-for-media-stream",
                "--autoplay-policy=no-user-gesture-required",
            ])
            page = browser.new_page()
            page.on("pageerror", lambda e: errors.append(str(e)))
            page.goto(URL, wait_until="domcontentloaded")
            page.wait_for_timeout(4000)
            page.evaluate("document.querySelector('.intro-x')?.click()")
            res = page.evaluate(RENDER_JS)
            print(f"wasm-vs-mirror: {res}")
            oracle = page.evaluate(ORACLE_JS)
            print(f"eapo-oracle: {oracle}")
            center = page.evaluate(CENTER_JS)
            print(f"center: {center}")
            front = page.evaluate(FRONT_JS)
            print(f"front-direct: {front}")
            decor = page.evaluate(DECORRELATE_JS)
            print(f"decorrelate: {decor}")
            center_direct = page.evaluate(CENTER_DIRECT_JS)
            print(f"center-direct: {center_direct}")
            lfe = page.evaluate(LFE_JS)
            print(f"lfe: {lfe}")
            blend = page.evaluate(BLEND_JS)
            print(f"blend: {blend}")
            collapse_eff = page.evaluate(COLLAPSE_EFF_JS)
            print(f"collapse/efficient/calibration: {collapse_eff}")
            try:
                diag = page.evaluate("window.__upmix71.diagnoseCenter()")
                print(f"center-diagnostic: {diag}")
            except Exception as e:
                print(f"center-diagnostic unavailable: {e}")
            loc = page.evaluate(LOCALIZE_JS)
            print(f"localize: {loc}")
            ui = page.evaluate(UI_JS)
            print(f"ui: {ui}")
            page.evaluate("document.getElementById('upmix71Panel')?.scrollIntoView()")
            page.wait_for_timeout(600)
            page.screenshot(path="/private/var/folders/5z/k9jn1f8s7pqbb6tlrh8l1fv40000gn/T/opencode/upmix71-panel.png")
            browser.close()
    finally:
        server.terminate()

    fails = []
    if errors:
        fails.append(f"pageerrors: {errors[:3]}")
    if res.get("relDb") is None:
        fails.append(f"WASM stage unavailable: {res.get('wasmErr')}")
    elif res["relDb"] > -80:
        fails.append(f"WASM-vs-mirror residual {res['relDb']:.1f} dB > -80 dB gate")
    on = ui["on"]
    if not on["enabled"] or not on["info"] or not on["info"]["wired"]:
        fails.append(f"enable smoke failed: {on}")
    if on["rows"] != 8:
        fails.append(f"channel rows = {on['rows']}, expected 8")
    if ui["off"]["enabled"]:
        fails.append("disable smoke failed: still enabled")
    for key in ("onProbe", "offProbe", "mirrorProbe", "brirProbe"):
        if not (ui[key]["rms"] > 0.02):
            fails.append(f"realtime audio silent at {key}: rms={ui[key]['rms']}")
    if ui["mirrorInfo"]["backend"] != "mirror":
        fails.append(f"forced mirror backend not selected: {ui['mirrorInfo']}")
    if ui["brirInfo"]["backend"] != "wasm" or not ui["brirInfo"].get("collapsed") or not (4096 <= ui["brirInfo"]["taps"] <= 4118):
        fails.append(f"BRIR mode backend/collapsed/taps wrong: {ui['brirInfo']}")
    expect_conv = {-180: 180, -135: 135, -90: 90, -30: 30, 0: 0, 30: 330, 90: 270, 135: 225, 180: 180}
    for a, want in expect_conv.items():
        got = res.get("conv", {}).get(str(a))
        if got != want:
            fails.append(f"azimuth conversion {a}: got {got}, want {want}")
    dfg = ui.get("dfGraph", {})
    if not dfg.get("aggInfo", {}).get("available") or not (dfg.get("maxDiffDb", 0) > 1.0) or dfg.get("sumBadgeOn") != "ON" or not dfg.get("dfCurveOn") or dfg.get("dfCurveOff") or not dfg.get("dfToggledOff") or not dfg.get("dfToggledBackOn"):
        fails.append(f"surround DF graph not applied: {dfg}")
    pd = ui.get("presetDom", {})
    if pd.get("tslike") != {"sel": "tslike", "method": "A", "fd": -3, "sl": -9} or pd.get("reference") != {"sel": "reference", "method": "B", "fd": 0, "sl": 0}:
        fails.append(f"layout dropdown DOM path broken (stuck select regression): {pd}")
    if pd.get("gainEdit") != {"sl": -4, "sel": "reference", "method": "A"}:
        fails.append(f"gain edit after preset re-applied/reset preset (toast regression): {pd.get('gainEdit')}")
    gate = ui.get("gate", {})
    if gate.get("enabled") or gate.get("synthCalls") != 0 or gate.get("gridCalls") != 0:
        fails.append(f"prep gate failed (toggle triggered generation or enabled unprepared): {gate}")
    for spk, m in loc.items():
        if not (m["ipsiPk"] > m["contraPk"] * 1.3 and m["ipsiAt"] < m["contraAt"]):
            fails.append(f"localization {spk} mirrored/wrong: {m}")
    for mode, r in (oracle or {}).items():
        if r.get("mirrorRelDb") is None or r["mirrorRelDb"] > -80:
            fails.append(f"E-APO oracle[{mode}] mirror residual {r.get('mirrorRelDb')} > -80 dB")
        if r.get("wasmRelDb") is None or r["wasmRelDb"] > -80:
            fails.append(f"E-APO oracle[{mode}] wasm residual {r.get('wasmRelDb')} ({r.get('wasmErr')}) > -80 dB")
    cen = center or {}
    if not cen.get("enhanced") or abs(cen["enhanced"].get("ildDb", 99)) > 0.05 or cen["enhanced"].get("itdSamp") != 0:
        fails.append(f"enhanced center not symmetrized: {cen.get('enhanced')}")
    if not cen.get("exact") or abs(cen["exact"].get("ildDb", 0)) < 0.5:
        fails.append(f"exact center asymmetry lost (should preserve): {cen.get('exact')}")
    fr = front or {}
    if not fr.get("zero") or fr["zero"].get("maxDiffNonCenter") != 0:
        fails.append(f"frontDirect 0 dB not identity on non-center paths: {fr.get('zero')}")
    if fr.get("zero") and fr.get("minus6"):
        if not (fr["minus6"]["drFL"] < fr["zero"]["drFL"] * 0.85 and fr["minus6"]["drFRcont"] < fr["zero"]["drFRcont"] * 0.9):
            fails.append(f"frontDirect -6 dB did not reduce FL/FR direct ratio: {fr['zero']['drFL']}->{fr['minus6']['drFL']}, {fr['zero']['drFRcont']}->{fr['minus6']['drFRcont']}")
        if abs(fr["minus6"]["drSL"] - fr["zero"]["drSL"]) > 1e-12:
            fails.append(f"frontDirect touched SL (side) path: {fr['zero']['drSL']}->{fr['minus6']['drSL']}")
        if abs(fr["minus6"].get("centerIldDb", 99)) > 0.05:
            fails.append(f"frontDirect broke center symmetrization ILD: {fr['minus6'].get('centerIldDb')}")
    else:
        fails.append(f"front-direct sections missing: {fr}")
    dec = decor or {}
    if dec.get("off") and dec.get("on") and dec.get("exact"):
        if dec["on"]["maxPreDiff"] != 0:
            fails.append(f"decorrelate touched direct/early region: {dec['on']['maxPreDiff']}")
        if not (dec["off"]["tailCorr"] > 0.9 and abs(dec["on"]["tailCorr"]) < 0.6):
            fails.append(f"decorrelate tail coherence not collapsed: off={dec['off']['tailCorr']} on={dec['on']['tailCorr']}")
        if not (0.7 < dec["on"]["tailEnergyRatio"] < 1.42):
            fails.append(f"decorrelate tail energy not preserved: {dec['on']['tailEnergyRatio']}")
        if dec["exact"]["tailCorr"] < 0.9 or dec["exact"]["maxPreDiff"] != 0:
            fails.append(f"exact profile affected by decorrelation: {dec['exact']}")
    else:
        fails.append(f"decorrelate sections missing: {dec}")
    cd = center_direct or {}
    if not cd.get("drC0") or not cd.get("drC6"):
        fails.append(f"center-direct sections missing: {cd}")
    else:
        if not (cd["drC6"][0] < cd["drC0"][0] * 0.9 and cd["drC6"][1] < cd["drC0"][1] * 0.9):
            fails.append(f"center pull-back did not reduce C direct ratio: {cd['drC0']}->{cd['drC6']}")
        if cd.get("flFrMaxDiff") != 0:
            fails.append(f"center pull-back touched FL/FR: maxDiff={cd.get('flFrMaxDiff')}")
        if abs(cd.get("centerIldDb", 99)) > 0.05:
            fails.append(f"center pull-back broke center ILD: {cd.get('centerIldDb')}")
        if cd.get("exactMaxDiff") != 0:
            fails.append(f"Exact profile not immune to center pull-back: maxDiff={cd.get('exactMaxDiff')}")
    lf = lfe or {}
    if lf.get("enhUpmixRow3") != [0.5, 0.5] or not (lf.get("enhUpmixGain3", 0) > 0):
        fails.append(f"Enhanced upmix LFE row/gain wrong: {lf}")
    if not lf.get("exactUpmixRow3Zero") or lf.get("exactUpmixGain3") != 0:
        fails.append(f"Exact LFE not inert: {lf}")
    if lf.get("trueOnCrowSlot3") != 0 or lf.get("trueOnLfeRowSlot3") != 1 or lf.get("trueMutedCrowSlot3") != 1:
        fails.append(f"True-mode SUB reroute/fallback wrong: {lf}")
    if lf.get("panelEnh") != {"gainDis": False, "muteDis": False} or lf.get("panelExact") != {"gainDis": True, "muteDis": True}:
        fails.append(f"LFE panel enablement wrong: {lf.get('panelEnh')} / {lf.get('panelExact')}")
    if lf.get("collapsedRelDb") is None or lf["collapsedRelDb"] > -80:
        fails.append(f"LFE collapsed equivalence failed: {lf.get('collapsedRelDb')}")
    if lf.get("wasmRelDb") is None or lf["wasmRelDb"] > -80:
        fails.append(f"LFE WASM equivalence failed ({lf.get('wasmErr')}): {lf.get('wasmRelDb')}")
    bl = blend or {}
    if not (bl.get("pkL") == 100 and bl.get("pkR") == 112):
        fails.append(f"blend peak alignment/ITD not preserved: {bl}")
    if not (bl.get("eRatioL") and 0.99 < bl["eRatioL"] < 1.01 and 0.99 < bl.get("eRatioR", 0) < 1.01):
        fails.append(f"blend energy not preserved: {bl}")
    ce = collapse_eff or {}
    if not ce.get("collapsed") or ce.get("collapsedMirrorRelDb") is None or ce["collapsedMirrorRelDb"] > -80:
        fails.append(f"collapsed mirror equivalence failed: {ce}")
    if ce.get("collapsedWasmRelDb") is None or ce["collapsedWasmRelDb"] > -80:
        fails.append(f"collapsed WASM equivalence failed ({ce.get('collapsedWasmErr')}): {ce}")
    if ce.get("efficientRelDb") is None or ce["efficientRelDb"] > -80 or ce.get("efficientVariant") != "512" or ce.get("efficientPartition") != 512:
        fails.append(f"efficient 512 variant failed ({ce.get('efficientErr')}): {ce}")
    if not ce.get("calibTrims") or min(ce["calibTrims"]) != 0 or ce.get("calibSpread", 99) > 0.75:
        fails.append(f"onset calibration failed: peaks={ce.get('calibPeaks')} trims={ce.get('calibTrims')} spread={ce.get('calibSpread')}")
    pr = ce.get("preset") or {}
    if not pr.get("ok") or pr.get("mode") != "upmix71" or pr.get("fl") != -45 or pr.get("fr") != 45 or not pr.get("lfeMuted") or pr.get("elev") != 0 or pr.get("selectValue") != "wide":
        fails.append(f"layout preset failed: {pr}")
    ts = ce.get("tslike") or {}
    if not ts.get("ok") or ts.get("method") != "A" or ts.get("profile") != "enhanced" or ts.get("fd") != -3 or ts.get("cd") != 0 or not ts.get("decor") or ts.get("slGain") != -9 or ts.get("rrGain") != -9 or ts.get("cGain") != 0 or ts.get("selectValue") != "tslike":
        fails.append(f"TS-like preset failed: {ts}")
    rs = ce.get("referenceReset") or {}
    if not rs.get("ok") or rs.get("method") != "B" or rs.get("fd") != 0 or rs.get("cd") != 0 or rs.get("slGain") != 0 or rs.get("selectValue") != "reference":
        fails.append(f"Reference reset after TS-like failed: {rs}")
    if fails:
        print("FAIL:", "; ".join(fails))
        return 1
    print("PASS")
    return 0

if __name__ == "__main__":
    sys.exit(main())
