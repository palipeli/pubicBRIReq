// Cost of the briq core alone: ns per frame for the reference preset with the
// reference BRIR, per render-quantum size, and per op (chain with one op removed).
// On a Mac, "taskpolicy -b node ..." runs it on the efficiency cores, where a
// background tab's audio runs.
// Usage: node tests/briq-bench.mjs [--root DIR] [--ops]
import fs from "node:fs";
import path from "node:path";
import vm from "node:vm";
const here = path.resolve(path.dirname(new URL(import.meta.url).pathname), "..");
const arg = (n) => { const i = process.argv.indexOf(n); return i > 0 ? process.argv[i + 1] : null; };
const root = arg("--root") || here;
const src = fs.readFileSync(path.join(root, "js/briq-worklet.js"), "utf8");
const wasm = fs.readFileSync(path.join(root, "vendor/briq/briq-simd.wasm"));
const preset = JSON.parse(fs.readFileSync(path.join(here, "test_suite/Michelle's RED tuning.effetune_preset"), "utf8"));
const sandbox = { console, WeakMap, Map, Set, WebAssembly, Uint8Array, state: {}, window: {}, loadLivePrefs: () => ({}),
  getEffeTuneIrStageParams: (p) => p?.pipeline?.find((s) => s.name === "IR Reverb")?.parameters || null };
vm.createContext(sandbox);
vm.runInContext(src + "\nthis.convert = pipelineToBriqChain;", sandbox);
const pipeline = (preset.pipeline || preset.pluginStates || preset).map((s) => ({
  ...s, name: s.name ?? s.nm, enabled: s.enabled ?? s.en, channel: s.channel ?? s.ch, parameters: s.parameters ?? s }));
const { doc } = sandbox.convert({ pipeline }, true);
const wavName = fs.readdirSync(path.join(here, "test_suite")).find((f) => f.startsWith("BRIR"));
const wav = fs.readFileSync(path.join(here, "test_suite", wavName));
let o = 12, fmt, data;
while (o < wav.length) { const id = wav.toString("latin1", o, o + 4), n = wav.readUInt32LE(o + 4);
  if (id === "fmt ") fmt = o + 8; if (id === "data") data = [o + 8, n]; o += 8 + n + (n & 1); }
const ch = wav.readUInt16LE(fmt + 2), bytes = wav.readUInt16LE(fmt + 14) / 8;
const frames = Math.floor(data[1] / ch / bytes);
const ir = new Float32Array(4 * frames);
for (let f = 0; f < frames; f++) for (let c = 0; c < 4; c++) {
  const p = data[0] + (f * ch + c) * bytes;
  ir[c * frames + f] = bytes === 4 ? wav.readFloatLE(p) : wav.readIntLE(p, bytes) / 2 ** (bytes * 8 - 1);
}
async function engine(chain, hostBlock = 0) {
  const ex = (await WebAssembly.instantiate(wasm, {})).instance.exports;
  ex.set_relaxed_simd?.(1);
  const json = new TextEncoder().encode(JSON.stringify({ version: 1, chain }));
  const doc = ex.alloc_bytes(json.length); new Uint8Array(ex.memory.buffer).set(json, doc);
  const meta = ex.alloc_bytes(40);
  const hasIr = chain.some((s) => s.type === "IRReverb");
  const a = [doc, json.length, 48000, hasIr ? 4 : 0, hasIr ? frames : 0, -1];
  const need = ex.compile_program(...a, 0, 0, 0, 0, meta);
  const out = ex.alloc_bytes(need), ops = ex.alloc_bytes(4096);
  const got = ex.compile_program(...a, out, need, ops, 1024, meta);
  const prog = new Uint8Array(ex.memory.buffer, out, got).slice();
  if (hasIr) { const p = ex.ir_reserve(ir.length); new Float32Array(ex.memory.buffer, p, ir.length).set(ir); }
  new Uint8Array(ex.memory.buffer).set(prog, ex.program_ptr());
  ex.set_host_block?.(hostBlock);
  if (ex.load_program(got)) throw new Error("load_program");
  return ex;
}
function nsPerFrame(ex, q) {
  const inp = new Float32Array(ex.memory.buffer, ex.staging_in_ptr(), 2 * ex.max_frames());
  for (let i = 0; i < inp.length; i++) inp[i] = Math.sin(i * 0.0137) * 0.3 + (((i * 7919) % 1000) / 1000 - 0.5) * 0.1;
  const go = (n) => { for (let i = 0; i < n; i += q) ex.process(ex.staging_in_ptr(), ex.staging_out_ptr(), q); };
  go(48000 * 2);
  const runs = [];
  for (let r = 0; r < 7; r++) { const t = process.cpuUsage(); go(48000 * 2); const u = process.cpuUsage(t); runs.push((u.user + u.system) / 96); }
  return runs.sort((a, b) => a - b)[3];
}
const all = doc.chain;
const full = await engine(all);
console.log("chain:", all.map((s) => s.type).join(", "), "| ir", frames, "| memory", full.memory.buffer.byteLength / 1048576, "MB");
for (const q of [128, 256, 512, 1024]) { const ns = nsPerFrame(full, q); console.log(`quantum ${q}: ${ns.toFixed(1)} ns/frame = ${(ns * 48000 / 1e7).toFixed(2)}% of a core`); }
for (const q of [256, 512, 1024, 2048]) { const ns = nsPerFrame(await engine(all, q), q); console.log(`in step with ${q}: ${ns.toFixed(1)} ns/frame = ${(ns * 48000 / 1e7).toFixed(2)}% of a core`); }
if (process.argv.includes("--ops")) {
  const base = nsPerFrame(full, 128);
  for (let i = 0; i < all.length; i++) {
    const ns = nsPerFrame(await engine(all.filter((_, j) => j !== i)), 128);
    console.log(`  ${all[i].type} (${all[i].channel}): ${(base - ns).toFixed(1)} ns/frame`);
  }
}
