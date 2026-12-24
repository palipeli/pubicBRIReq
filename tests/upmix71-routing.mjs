#!/usr/bin/env node
// upmix71 routing oracle: vendor/upmix71 `routing`/`speaker_gain_lin`
// vs independent JS transcriptions of computeUpmix71Routing and
// upmix71SpeakerGainLin (js/upmix71.js semantics for resolved modes).
// Matrix/gain/delay outputs are f32; gains allow 1-ulp pow differences.
// Run: node tests/upmix71-routing.mjs
import { readFileSync } from "node:fs";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";

const ROOT = join(dirname(fileURLToPath(import.meta.url)), "..");
const MODES = ["2.0", "upmix71", "upmix51", "true51", "true71", "downmix71"];
const SPEAKERS = ["FL", "FR", "C", "LFE", "SL", "SR", "RL", "RR"];

function roundHalfEven(x) {
  const f = Math.floor(x);
  const diff = x - f;
  if (diff > 0.5) return f + 1;
  if (diff < 0.5) return f;
  return f % 2 === 0 ? f : f + 1;
}
const clampNum = (v, lo, hi, dflt) => (isFinite(v) ? Math.max(lo, Math.min(hi, v)) : dflt);
const db2lin = (db) => Math.pow(10.0, db / 20.0);

function speakerActiveForMode(s, mode, enhanced) {
  if (s === 3) return enhanced && (mode === "upmix71" || mode === "upmix51" || mode === "true51" || mode === "true71");
  if (mode === "2.0" || mode === "downmix71") return s < 2;
  if (mode === "upmix51") return s < 6;
  if (mode === "true51") return s === 0 || s === 1 || s === 2 || s === 6 || s === 7;
  return true;
}
function speakerGainLin(cfg, spkIdx, mode) {
  const ch = cfg.channels[SPEAKERS[spkIdx]];
  if (!ch || ch.muted) return 0;
  if (!speakerActiveForMode(spkIdx, mode, cfg.profile !== "exact")) return 0;
  return db2lin(Number(ch.gainDb) || 0);
}
function jsRouting(cfg) {
  const mode = cfg.mode;
  const m = new Float32Array(64);
  const set = (s, slot, v) => { m[s * 8 + slot] = v; };
  const delays = new Float32Array(8);
  const isB = cfg.method !== "A";
  const enhanced = cfg.profile !== "exact";
  const lfeUnmuted = enhanced && cfg.channels?.LFE && !cfg.channels.LFE.muted;
  if (mode === "2.0") {
    set(0, 0, 1); set(1, 1, 1);
  } else if (mode === "upmix71" || mode === "upmix51") {
    const adj = isB ? 0.6237 : 0.8128;
    const r2 = (v) => roundHalfEven(v * 100) / 100;
    const front = r2((isB ? 1.0 : 0.5) * adj);
    const side = r2((isB ? 0.7 : 0.3) * adj);
    const rear = r2((isB ? 0.5 : 0.3) * adj);
    const center = r2((isB ? 0.7 : 0.2) * adj);
    set(0, 0, front); set(1, 1, front);
    set(2, 0, center); set(2, 1, center);
    if (enhanced) { set(3, 0, 0.5); set(3, 1, 0.5); }
    if (isB) {
      set(4, 0, side); set(4, 1, -side); set(5, 0, -side); set(5, 1, side);
      set(6, 0, rear); set(6, 1, -rear); set(7, 0, -rear); set(7, 1, rear);
    } else {
      set(4, 0, side); set(5, 1, side);
      set(6, 0, rear); set(7, 1, rear);
    }
    if (mode === "upmix51") m.fill(0, 6 * 8, 8 * 8);
    delays[4] = delays[5] = clampNum(Number(cfg.sideDelaySamples) || 0, 0, 512, 0);
    delays[6] = delays[7] = clampNum(Number(cfg.rearDelaySamples) || 0, 0, 512, 0);
    if (mode === "upmix51") { delays[6] = delays[7] = 0; }
  } else if (mode === "true71") {
    set(0, 0, 1); set(1, 1, 1);
    set(2, 2, 1);
    if (lfeUnmuted) set(3, 3, 1); else set(2, 3, 1);
    set(4, 4, 1); set(5, 5, 1); set(6, 6, 1); set(7, 7, 1);
  } else if (mode === "true51") {
    set(0, 0, 1); set(1, 1, 1);
    set(2, 2, 1);
    if (lfeUnmuted) set(3, 3, 1); else set(2, 3, 1);
    set(6, 4, 1); set(7, 5, 1);
  } else if (mode === "downmix71") {
    const d = 0.707;
    set(0, 0, 1); set(0, 2, d); set(0, 3, d); set(0, 4, d); set(0, 6, d);
    set(1, 1, 1); set(1, 2, d); set(1, 3, d); set(1, 5, d); set(1, 7, d);
  }
  for (let s = 0; s < 8; s++) delays[s] = Math.max(0, delays[s] + (Number(cfg.calibDelays?.[s]) || 0));
  const gains = new Float32Array(8);
  for (let s = 0; s < 8; s++) gains[s] = speakerGainLin(cfg, s, mode);
  return { mode, matrix: m, gains, delays };
}

let failures = 0;
function check(name, ok, detail = "") {
  if (!ok) failures++;
  console.log(`${ok ? "PASS" : "FAIL"} ${name}${detail ? " — " + detail : ""}`);
}

function cfgFor(mode, method, profile, lfeMuted, gainsDb, delays) {
  const channels = {};
  SPEAKERS.forEach((id, i) => { channels[id] = { gainDb: gainsDb[i], muted: id === "LFE" ? lfeMuted : (i === 5 && gainsDb[8 + i]) }; });
  return {
    mode, method, profile,
    sideDelaySamples: delays[0], rearDelaySamples: delays[1],
    calibDelays: delays.slice(2),
    channels,
  };
}

const variants = ["upmix71.wasm", "upmix71-128simd.wasm", "upmix71-512.wasm"];
const gainSets = [
  [0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0],
  [2.5, -3, 1.5, 6, -1, 0.5, -2, 4, 0, 0, 0, 0, 0, 1, 1, 0],
  [-12, 8, 0, -6, 3, -3, 1, -1, 0, 0, 0, 0, 0, 0, 0, 0],
];
const delaySets = [[0, 10, 0, 0, 0, 0, 0, 0, 0, 0], [512, 33.75, 1.5, 2, 3, 4, 5, 6, 7, 8], [9999, -5, 0.125, 0, 0, 0, 0, 0, 511.5, 0]];

for (const variant of variants) {
  const bytes = readFileSync(join(ROOT, "vendor/upmix71", variant));
  const { instance } = await WebAssembly.instantiate(bytes, {});
  const ex = instance.exports;
  if (typeof ex.routing !== "function") { check(`${variant} routing export`, false); continue; }
  const allocF64 = (arr) => { const p = ex.alloc_bytes(arr.byteLength); new Float64Array(ex.memory.buffer, p, arr.length).set(arr); return p; };
  const allocU8 = (arr) => { const p = ex.alloc_bytes(Math.max(8, arr.length)); new Uint8Array(ex.memory.buffer, p, arr.length).set(arr); return p; };
  let matrixDiff = 0, gainDiff = 0, delayDiff = 0, gainLinDiff = 0, cases = 0;
  for (const mode of MODES) for (const method of ["A", "B"]) for (const profile of ["exact", "enhanced"]) for (const lfeMuted of [true, false]) {
    for (let gi = 0; gi < gainSets.length; gi++) {
      const gainsDb = gainSets[gi];
      const delays = delaySets[(gi + cases) % delaySets.length];
      const cfg = cfgFor(mode, method, profile, lfeMuted, gainsDb, delays);
      const ref = jsRouting(cfg);
      const calibP = allocF64(Float64Array.from(cfg.calibDelays.map((v) => Number(v) || 0)));
      const gdbP = allocF64(Float64Array.from(SPEAKERS.map((id) => Number(cfg.channels[id].gainDb) || 0)));
      const flags = Uint8Array.from(SPEAKERS.map((id) => (cfg.channels[id] ? 1 : 0) | (cfg.channels[id]?.muted ? 2 : 0)));
      const chP = allocU8(flags);
      const mP = ex.alloc_bytes(64 * 4), gP = ex.alloc_bytes(8 * 4), dP = ex.alloc_bytes(8 * 4);
      const isB = cfg.method !== "A" ? 1 : 0;
      const enhanced = cfg.profile !== "exact" ? 1 : 0;
      const lfeUnmuted = enhanced && !cfg.channels.LFE.muted ? 1 : 0;
      const modeCode = MODES.indexOf(mode);
      const rc = ex.routing(modeCode, isB, enhanced, lfeUnmuted, Number(cfg.sideDelaySamples) || 0, Number(cfg.rearDelaySamples) || 0, calibP, gdbP, chP, mP, gP, dP);
      if (rc !== 1) { matrixDiff = Infinity; break; }
      const mGot = new Float32Array(ex.memory.buffer, mP, 64);
      const gGot = new Float32Array(ex.memory.buffer, gP, 8);
      const dGot = new Float32Array(ex.memory.buffer, dP, 8);
      for (let i = 0; i < 64; i++) matrixDiff = Math.max(matrixDiff, Math.abs(mGot[i] - ref.matrix[i]));
      for (let i = 0; i < 8; i++) {
        gainDiff = Math.max(gainDiff, Math.abs(gGot[i] - ref.gains[i]) / Math.max(1e-12, Math.abs(ref.gains[i])));
        delayDiff = Math.max(delayDiff, Math.abs(dGot[i] - ref.delays[i]));
        const gl = ex.speaker_gain_lin(modeCode, i, Number(cfg.channels[SPEAKERS[i]].gainDb) || 0, flags[i], enhanced);
        gainLinDiff = Math.max(gainLinDiff, Math.abs(gl - ref.gains[i]) / Math.max(1e-12, Math.abs(ref.gains[i])));
      }
      ex.free_bytes(calibP, 64); ex.free_bytes(gdbP, 64); ex.free_bytes(chP, 8);
      ex.free_bytes(mP, 256); ex.free_bytes(gP, 32); ex.free_bytes(dP, 32);
      cases++;
    }
  }
  const tag = variant.replace("upmix71", "").replace(".wasm", "");
  check(`${tag} routing matrix (${cases} cfgs)`, matrixDiff === 0, `maxDiff=${matrixDiff}`);
  check(`${tag} routing gains relDiff<=1e-6`, gainDiff <= 1e-6, `maxRel=${gainDiff.toExponential(2)}`);
  check(`${tag} routing delays exact`, delayDiff === 0, `maxDiff=${delayDiff}`);
  check(`${tag} speaker_gain_lin relDiff<=1e-6`, gainLinDiff <= 1e-6, `maxRel=${gainLinDiff.toExponential(2)}`);
}

console.log(failures ? `\n${failures} FAILURE(S)` : "\nall upmix71-routing gates passed");
process.exit(failures ? 1 : 0);
