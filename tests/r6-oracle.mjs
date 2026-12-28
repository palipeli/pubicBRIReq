// R6 oracle gate: briq-surround params port (native/briq-surround/src/params.rs)
// vs the JS originals in js/briq-surround.js loaded into a stubbed vm context
// with the real upmix71 WASM core injected (routing/speaker_gain_lin
// already delegate there in JS). ash-core design_biquad backs the JS
// computeBiquadCoeffs stub (LP coeffs in the params block).
//
// Usage: node tests/r6-oracle.mjs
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
const canon = (v) => {
  if (Array.isArray(v)) return `[${v.map(canon).join(",")}]`;
  if (v && typeof v === "object") return `{${Object.keys(v).sort().map((k) => `${JSON.stringify(k)}:${canon(v[k])}`).join(",")}}`;
  return JSON.stringify(v);
};
const deepEq = (a, b) => canon(a) === canon(b);
const maxDiff = (a, b, tol) => a && b && a.length === b.length && [...a].every((x, i) => Math.abs(x - b[i]) <= tol);

// --- WASM instances ------------------------------------------------------------
const upBytes = fs.readFileSync(path.join(ROOT, "vendor", "briq-surround", "briq-surround-128simd.wasm"));
const { instance: upInst } = await WebAssembly.instantiate(upBytes, {});
const ux = upInst.exports;
const ashBytes = fs.readFileSync(path.join(ROOT, "vendor", "ash-core", "ash-core-simd.wasm"));
const { instance: ashInst } = await WebAssembly.instantiate(ashBytes, {});
const ax = ashInst.exports;
ax.init();

function designBiquad(typeCode, f0, gainDb, q, fs) {
  const op = ax.alloc_bytes(40);
  try {
    if (!ax.design_biquad(typeCode, Number(f0) || 0, Number(gainDb) || 0, Number(q) || 0, fs, op)) return null;
    const o = new Float64Array(ax.memory.buffer, op, 5);
    return { b0: o[0], b1: o[1], b2: o[2], a1: o[3], a2: o[4] };
  } finally { ax.free_bytes(op, 40); }
}
const RBJ = { pk: 0, peaking: 0, ls: 1, lowshelf: 1, lsc: 1, hs: 2, highshelf: 2, hsc: 2, lp: 3, lowpass: 3, hp: 4, highpass: 4, bp: 5, bandpass: 5, no: 6, notch: 6, ap: 7, allpass: 7 };
function computeBiquadCoeffs(type, f0, gainDb, q, fs) {
  const t = (type || "pk").toLowerCase();
  if (RBJ[t] !== undefined) {
    const wc = designBiquad(RBJ[t], f0, gainDb, q, fs);
    if (wc) return wc;
  }
  throw new Error("ash-core unavailable (biquad design)");
}
function roundHalfEven(x) {
  const f = Math.floor(x);
  const diff = x - f;
  if (diff > 0.5) return f + 1;
  if (diff < 0.5) return f;
  return f % 2 === 0 ? f : f + 1;
}

// --- JS context with real briq-surround.js -------------------------------------------
const elStub = () => ({
  classList: { toggle() {}, add() {}, remove() {}, contains: () => false },
  style: {}, dataset: {}, textContent: "", innerHTML: "", value: "", checked: false,
  addEventListener() {}, appendChild() {}, remove() {}, click() {},
  querySelector: () => null, querySelectorAll: () => [], selectedOptions: [],
});
const J = {
  console, URL, Blob, File, Event, structuredClone, performance,
  setTimeout, clearTimeout, setInterval: () => 0, clearInterval() {},
  document: {
    getElementById: () => elStub(), createElement: () => elStub(), addEventListener() {},
    querySelectorAll: () => [], body: elStub(), documentElement: elStub(),
    readyState: "complete", hidden: false,
  },
  localStorage: { getItem: () => null, setItem() {}, removeItem() {} },
  navigator: { mediaDevices: {} },
  location: { href: "http://localhost/", search: "", hash: "" },
  state: { upmix71: null, sampleRate: 48000 },
  audioEngine: { ctx: null, trackLoaded: false },
  showToast() {}, syncSlotCardVisuals() {}, recalculateAll() {}, renderCanvas() {},
  computeBiquadCoeffs, roundHalfEven,
  __upmixEx: ux,
};
J.window = J;
J.globalThis = J;
J.self = J;
vm.createContext(J);
try {
  vm.runInContext(fs.readFileSync(path.join(ROOT, "tests", "reference", "briq-surround.js"), "utf8"), J, { filename: "js/briq-surround.js" });
} catch (e) {
  console.log(`  (load briq-surround.js: ${e.message?.slice(0, 100)} — continuing)`);
}
try { vm.runInContext("upmix71CoreEx = globalThis.__upmixEx;", J); } catch (e) {
  console.log(`  (inject core ex: ${e.message?.slice(0, 80)})`);
}
const jfn = (name) => vm.runInContext(name, J);

// --- Rust helpers ----------------------------------------------------------------
const enc = (s) => {
  const b = new TextEncoder().encode(s);
  const p = ux.alloc_bytes(Math.max(8, b.length));
  new Uint8Array(ux.memory.buffer, p, b.length).set(b);
  return { p, len: b.length };
};
const callJson = (fn, args) => {
  const need = fn(...args, 0, 0);
  if (!(need > 0)) return { need, value: null };
  const op = ux.alloc_bytes(need);
  const got = fn(...args, op, need);
  return { need, value: JSON.parse(new TextDecoder().decode(new Uint8Array(ux.memory.buffer, op, got))) };
};

const cfgs = [
  ["enhanced upmix71 B", {
    mode: "upmix71", profile: "enhanced", method: "B",
    channels: { FL: { gainDb: 3, muted: false }, LFE: { gainDb: -2, muted: false }, SL: { gainDb: 1.5, muted: true } },
    calibDelays: [0, 4, 0, 0, 12, 12, 30, 30], sideDelaySamples: 10, rearDelaySamples: 20,
    autoPreampMode: "all", preampDb: 0, frontDirectDb: -3, centerDirectDb: -5,
  }],
  ["exact true51 A off", {
    mode: "true51", profile: "exact", method: "A",
    channels: { C: { gainDb: -1, muted: false }, SUB: { gainDb: 0, muted: false } },
    calibDelays: [0, 0, 0, 0, 0, 0, 0, 0], autoPreampMode: "off", preampDb: -6,
    layout: "7.1",
  }],
  ["legacy minimal", { layout: "5.1", calibDelays: [1, 2], channels: {} }],
  ["downmix muted", {
    mode: "downmix71", profile: "enhanced", method: "B",
    channels: { FL: { gainDb: 0, muted: true }, FR: { gainDb: 2 } },
    calibDelays: [5, 5, 5, 5, 5, 5, 5, 5], autoPreampMode: "low", preampDb: 1.5,
    sideDelaySamples: 3.7, rearDelaySamples: 9.25,
  }],
];

// migrate
{
  const migrateJs = jfn("migrateUpmix71State");
  let ok = true;
  for (const [name, cfg] of cfgs) {
    J.state.upmix71 = JSON.parse(JSON.stringify(cfg));
    migrateJs();
    const jsCfg = JSON.parse(JSON.stringify(J.state.upmix71));
    const e = enc(JSON.stringify(cfg));
    const rustCfg = callJson(ux.upmix71_migrate_json, [e.p, e.len]).value;
    if (!deepEq(rustCfg, jsCfg)) {
      ok = false;
      console.log(`  migrate ${name}:\n    rust=${canon(rustCfg)}\n    js  =${canon(jsCfg)}`);
    }
  }
  check("upmix migrate", ok);
}

// round1 half-even
{
  const roundJs = jfn("upmix71Round1Db");
  const vals = [2.25, 2.35, -2.25, 0.05, 19.96, -100.4, 20.4, 1.15];
  const ok = vals.every((v) => ux.upmix71_round1_db(v) === roundJs(v));
  check("upmix round1Db half-even", ok, vals.map((v) => `${ux.upmix71_round1_db(v)}/${roundJs(v)}`).join(" "));
}

// params block + autoPreamp + worstCase
{
  const paramsJs = jfn("computeUpmix71Params");
  const peakDbJs = jfn("computeUpmix71PeakDb");
  const autoPreampJs = jfn("computeUpmix71AutoPreampDb");
  const worstJs = jfn("computeUpmix71WorstCaseDb");
  const routingJs = jfn("computeUpmix71Routing");
  const gainLinJs = jfn("upmix71SpeakerGainLin");
  const modeOfJs = jfn("upmix71ModeOf");
  let ok = true;
  for (const [name, cfg] of cfgs) {
    J.state.upmix71 = JSON.parse(JSON.stringify(cfg));
    // JS params path migrates + routes via WASM core (injected above).
    const jsParams = paramsJs(48000, 256);
    J.state.upmix71 = JSON.parse(JSON.stringify(cfg));
    const modeResolved = (cfg.autoPreampMode === "all" || cfg.autoPreampMode === "low" || cfg.autoPreampMode === "mid" || cfg.autoPreampMode === "off")
      ? cfg.autoPreampMode : cfg.autoPreamp === false ? "off" : "all";
    const peak = modeResolved === "off" ? 0 : peakDbJs("2.0", modeResolved);
    const e = enc(JSON.stringify(cfg));
    const op = ux.alloc_bytes(128 * 4);
    const rc = ux.upmix71_params_block(e.p, e.len, 48000, 256, peak, op);
    const rustParams = new Float32Array(ux.memory.buffer, op, 128);
    const paramsOk = rc === 1 && maxDiff(rustParams, jsParams, 1e-6);
    if (!paramsOk) {
      ok = false;
      let firstBad = -1;
      for (let i = 0; i < 128; i++) if (Math.abs(rustParams[i] - jsParams[i]) > 1e-6) { firstBad = i; break; }
      console.log(`  params ${name}: rc=${rc} firstBad=${firstBad} rust=${rustParams[firstBad]} js=${jsParams[firstBad]} peak=${peak}`);
    }
    // autoPreamp: JS (state) vs Rust (cfg + same peak)
    J.state.upmix71 = JSON.parse(JSON.stringify(cfg));
    const jsAuto = autoPreampJs();
    const rustAuto = ux.upmix71_auto_preamp_db(e.p, e.len, peak);
    if (Math.abs(jsAuto - rustAuto) > 1e-12) { ok = false; console.log(`  autoPreamp ${name}: rust=${rustAuto} js=${jsAuto}`); }
    // worstCase over JS routing matrix + JS speaker gains (layout 2.0)
    J.state.upmix71 = JSON.parse(JSON.stringify(cfg));
    const routing = routingJs(J.state.upmix71);
    const gains = Float64Array.from({ length: 8 }, (_, s) => gainLinJs(J.state.upmix71, s, "2.0"));
    const jsWorst = worstJs("2.0");
    const mP = ux.alloc_bytes(64 * 4);
    new Float32Array(ux.memory.buffer, mP, 64).set(routing.matrix);
    const gP = ux.alloc_bytes(8 * 8);
    new Float64Array(ux.memory.buffer, gP, 8).set(gains);
    const rustWorst = ux.upmix71_worst_case_db(mP, gP);
    if (Math.abs(jsWorst - rustWorst) > 1e-9) { ok = false; console.log(`  worstCase ${name}: rust=${rustWorst} js=${jsWorst}`); }
    if (modeOfJs(J.state.upmix71) !== modeOfJs(cfg)) { /* modeOf on raw cfg */ }
  }
  check("upmix params/autoPreamp/worstCase", ok);
}

console.log(failures.length ? `\n${failures.length} FAIL` : "\nall r6-oracle gates passed");
process.exit(failures.length ? 1 : 0);
