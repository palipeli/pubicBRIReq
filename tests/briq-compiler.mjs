#!/usr/bin/env node
// briq program compiler oracle: vendor/briq `compile_program` vs the JS
// compiler (js/briq-program.js) — byte-identical program bytes, ops,
// params, ir info; identical null cases.
// Run: node tests/briq-compiler.mjs [--scalar]
import fs from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { createRequire } from "node:module";

const require = createRequire(import.meta.url);
const { compileBriqProgram } = require("../js/briq-program.js");

const ROOT = path.dirname(path.dirname(fileURLToPath(import.meta.url)));
const scalar = process.argv.includes("--scalar");
const golden = JSON.parse(fs.readFileSync(path.join(ROOT, "tests", "effetune-golden.json"), "utf8"));
const bytes = fs.readFileSync(path.join(ROOT, "vendor", "briq", scalar ? "briq.wasm" : "briq-simd.wasm"));
const { instance } = await WebAssembly.instantiate(bytes, {});
const ex = instance.exports;
if (typeof ex.compile_program !== "function") { console.log("FAIL compile_program missing"); process.exit(1); }

function rustCompile(doc, opts) {
  const json = new TextEncoder().encode(JSON.stringify(doc));
  const docPtr = ex.alloc_bytes(Math.max(8, json.byteLength));
  new Uint8Array(ex.memory.buffer, docPtr, json.byteLength).set(json);
  const metaPtr = ex.alloc_bytes(5 * 8);
  // sizing call
  let need = ex.compile_program(docPtr, json.byteLength, opts.sampleRate ?? 48000, opts.irChannels ?? 0, opts.irFrames ?? 0, opts.topology ?? -1, 0, 0, 0, 0, metaPtr);
  if (need < 0) { ex.free_bytes(docPtr, Math.max(8, json.byteLength)); ex.free_bytes(metaPtr, 40); return null; }
  const meta = new Float64Array(ex.memory.buffer, metaPtr, 5);
  const [opCount, paramCount, irPresent, latency, topology] = meta;
  const outPtr = ex.alloc_bytes(Math.max(8, need));
  const opsPtr = ex.alloc_bytes(Math.max(8, opCount * 16));
  const got = ex.compile_program(docPtr, json.byteLength, opts.sampleRate ?? 48000, opts.irChannels ?? 0, opts.irFrames ?? 0, opts.topology ?? -1, outPtr, need, opsPtr, opCount * 4, metaPtr);
  const outBytes = got >= 0 ? new Uint8Array(ex.memory.buffer, outPtr, got).slice() : null;
  const ops = [];
  if (got >= 0) {
    const w = new Uint32Array(ex.memory.buffer, opsPtr, opCount * 4);
    for (let i = 0; i < opCount; i++) ops.push({ kind: w[i * 4], ch: w[i * 4 + 1] | 0, paramOfs: w[i * 4 + 2], paramCount: w[i * 4 + 3] });
  }
  // params: decode from bytes tail (header 48 + ops*32)
  let params = null;
  if (outBytes) {
    const dv = new DataView(outBytes.buffer, outBytes.byteOffset, outBytes.byteLength);
    const off = 48 + opCount * 32;
    params = new Float64Array(paramCount);
    for (let i = 0; i < paramCount; i++) params[i] = dv.getFloat64(off + i * 8, true);
  }
  ex.free_bytes(docPtr, Math.max(8, json.byteLength));
  ex.free_bytes(metaPtr, 40);
  ex.free_bytes(outPtr, Math.max(8, need));
  ex.free_bytes(opsPtr, Math.max(8, opCount * 16));
  if (!outBytes) return null;
  return {
    bytes: outBytes, ops, params,
    ir: irPresent ? { channels: opts.irChannels ?? 0, frames: opts.irFrames ?? 0, latency, topology: topology | 0 } : null,
  };
}

let failures = 0;
function check(name, ok, detail = "") {
  if (!ok) failures++;
  console.log(`${ok ? "PASS" : "FAIL"} ${name}${detail ? " — " + detail : ""}`);
}
function compare(name, doc, opts) {
  // JSON round-trip both sides (page path structuredClones; tests use objects)
  const docRt = JSON.parse(JSON.stringify(doc));
  const js = compileBriqProgram(docRt, opts);
  const rs = rustCompile(docRt, opts);
  if (js === null || rs === null) {
    check(name, (js === null) === (rs === null), `js=${js ? "ok" : "null"} rust=${rs ? "ok" : "null"}`);
    return;
  }
  let ok = js.bytes.length === rs.bytes.length;
  if (ok) for (let i = 0; i < js.bytes.length; i++) if (js.bytes[i] !== rs.bytes[i]) { ok = false; console.log(`  first byte diff at ${i}: js=${js.bytes[i]} rust=${rs.bytes[i]}`); break; }
  if (ok && JSON.stringify(js.ops.map(o => [o.kind, o.ch | 0, o.paramOfs, o.paramCount])) !== JSON.stringify(rs.ops.map(o => [o.kind, o.ch | 0, o.paramOfs, o.paramCount]))) ok = false;
  if (ok && (js.params.length !== rs.params.length || js.params.some((v, i) => !Object.is(v, rs.params[i])))) ok = false;
  if (ok && JSON.stringify(js.ir) !== JSON.stringify(rs.ir)) ok = false;
  check(name, ok, `${js.bytes.length} B, ${js.ops.length} ops`);
}

// golden chains
const irFrames = golden.meta.irFrames;
const irCh = golden.meta.irChannels.length;
for (const [id, c] of Object.entries(golden.cases)) {
  compare(`golden ${id}`, { version: 1, chain: c.chain }, { sampleRate: golden.meta.sampleRate, irChannels: irCh, irFrames, topology: 3 });
}

// synthetic edges
const synth = [
  ["empty chain", { version: 1, chain: [] }, {}],
  ["volume clamp hi", { chain: [{ id: "a", type: "Volume", channel: "all", parameters: { volume: 100 } }] }, {}],
  ["volume defaults", { chain: [{ id: "a", type: "Volume", parameters: {} }] }, {}],
  ["disabled skipped", { chain: [{ id: "a", type: "Volume", enabled: false, parameters: { volume: 5 } }, { id: "b", type: "Mute", parameters: {} }] }, {}],
  ["channels left/right/pair/num/bad", { chain: [
    { id: "a", type: "Volume", channel: "left", parameters: {} },
    { id: "b", type: "Volume", channel: "right", parameters: {} },
    { id: "c", type: "Volume", channel: "pair3", parameters: {} },
    { id: "d", type: "Volume", channel: 7, parameters: {} },
    { id: "e", type: "Volume", channel: "weird", parameters: {} },
  ] }, {}],
  ["tilt defaults+clamp", { chain: [{ id: "a", type: "TiltEQ", parameters: {} }, { id: "b", type: "TiltEQ", parameters: { pivotFrequency: 0.001, slope: 99 } }] }, {}],
  ["peq mixed types", { chain: [{ id: "a", type: "FifteenBandPEQ", parameters: {
    masterGain: 25,
    frequencies: [100, 20000, 99999, "x", null],
    gains: [3, -30, 0, 5, 1],
    qValues: [0.01, 1, 50, 2, 1],
    enabledBands: [true, false, 1, 0, "yes"],
    filterTypes: ["peaking", "lowShelf", "highPass", "bogusType", "notch"],
  } }] }, {}],
  ["crossfeed+balance+blend", { chain: [
    { id: "a", type: "CrossfeedFilter", parameters: { level: -100, delay: 5, lowPassFrequency: 10 } },
    { id: "b", type: "StereoBalance", parameters: { balance: 2 } },
    { id: "c", type: "StereoBlend", parameters: { stereo: 999 } },
  ] }, {}],
  ["ms matrix", { chain: [
    { id: "a", type: "MSMatrix", parameters: { mode: 1, swap: true, midGain: 99, sideGain: -99 } },
    { id: "b", type: "MSMatrix", parameters: { mode: "1", swap: 0 } },
    { id: "c", type: "MSMatrix", parameters: { mode: 0 } },
  ] }, {}],
  ["ir defaults no-ir-opts", { chain: [{ id: "a", type: "IRReverb", parameters: {} }] }, { irChannels: 4, irFrames: 1000 }],
  ["ir trueStereo lat0 drydisabled", { chain: [{ id: "a", type: "IRReverb", parameters: { channelMode: "trueStereo", latency: 0, wetLevel: -3, dryEnabled: false, preDelay: 2.5 } }] }, { sampleRate: 44100, irChannels: 2, irFrames: 500, topology: 1 }],
  ["ir matrix -> null", { chain: [{ id: "a", type: "IRReverb", parameters: { channelMode: "matrix" } }] }, {}],
  ["ir decimated -> null", { chain: [{ id: "a", type: "IRReverb", parameters: { convolutionRate: "half" } }] }, {}],
  ["ir bad latency -> 128", { chain: [{ id: "a", type: "IRReverb", parameters: { latency: 999 } }] }, { irChannels: 1, irFrames: 10 }],
  ["unknown type -> null", { chain: [{ id: "a", type: "Bogus", parameters: {} }] }, {}],
  ["timealign clamp", { chain: [{ id: "a", type: "TimeAlignment", parameters: { delay: 9999 } }] }, {}],
  ["polarity+mute zero params", { chain: [{ id: "a", type: "PolarityInversion", parameters: {} }, { id: "b", type: "Mute", parameters: {} }] }, {}],
];
for (const [name, doc, opts] of synth) compare(name, doc, opts);

console.log(failures ? `\n${failures} FAILURE(S)` : "\nall briq-compiler gates passed");
process.exit(failures ? 1 : 0);
