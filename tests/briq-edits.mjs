// Two builds of the briq core, with the same edits while they play: bands moved and
// switched on and off, gains, tilt, silence, a reset, at several block sizes.
// Usage: node tests/briq-edits.mjs OLD.wasm [NEW.wasm]   (gate: <= -100 dB relative)
import fs from "node:fs";
import path from "node:path";
const root = path.resolve(path.dirname(new URL(import.meta.url).pathname), "..");
const [oldPath, newPath = path.join(root, "vendor/briq/briq-simd.wasm")] = process.argv.slice(2);
const RATE = 48000, IR = 6000;

const peq = (id, channel, f, g, q, types, on, masterGain = 0) => ({ id, type: "FifteenBandPEQ", channel,
  parameters: { frequencies: f, gains: g, qValues: q, filterTypes: types, enabledBands: on, masterGain } });
const CHAIN = [
  { id: "v", type: "Volume", channel: "all", parameters: { volume: -6 } },
  peq("a", "all", [30, 200, 1000, 5000, 12000], [6, -4, 3, -9, 5], [0.7, 1, 4, 1, 2], ["lowShelf", "peaking", "peaking", "peaking", "highShelf"], [true, true, true, false, true]),
  peq("b", "left", [60, 900, 3000], [3, -2, 4], [0.7, 2, 1], ["peaking", "notch", "peaking"], [true, true, true], -2),
  peq("c", "right", [8000, 20], [-7, 0], [9, 0.7], ["peaking", "highPass"], [true, true]),
  { id: "t", type: "TiltEQ", channel: "all", parameters: { pivotFrequency: 900, slope: 1.5 } },
  { id: "b2", type: "StereoBlend", channel: "all", parameters: { stereo: 80 } },
  { id: "i", type: "IRReverb", channel: "all", parameters: { wetLevel: -3, dryEnabled: false, latency: 1024 } },
  { id: "d", type: "StereoBalance", channel: "all", parameters: { balance: 0.1 } },
];
const edit = (id, change) => (chain) => change(chain.find((s) => s.id === id).parameters);
// [second, edit]; null is a reset
const EDITS = [
  [0.5, edit("a", (p) => (p.gains[1] = 5))], [0.503, edit("a", (p) => (p.gains[1] = -5))],
  [0.8, edit("a", (p) => (p.enabledBands[3] = true))], [1.1, edit("a", (p) => (p.enabledBands[0] = false))],
  [1.3, edit("b", (p) => (p.masterGain = 4))], [1.5, edit("t", (p) => (p.slope = -3))], [1.6, edit("t", (p) => (p.slope = 0))],
  [1.8, edit("v", (p) => (p.volume = 0))], [2.0, edit("b2", (p) => (p.stereo = 120))], [2.1, edit("d", (p) => (p.balance = -0.5))],
  [2.3, edit("a", (p) => (p.frequencies[0] = 45))], [2.4, edit("c", (p) => (p.filterTypes[1] = "allPass"))],
  [4.6, edit("a", (p) => (p.enabledBands[0] = true))], [4.8, null],
];
const quiet = (t) => t > 2.6 && t < 4.2;

async function run(file, block, relaxed) {
  const ex = (await WebAssembly.instantiate(fs.readFileSync(file), {})).instance.exports;
  ex.set_relaxed_simd(relaxed);
  const compile = (chain) => {
    const json = new TextEncoder().encode(JSON.stringify({ version: 1, chain }));
    const doc = ex.alloc_bytes(json.length), meta = ex.alloc_bytes(40), ops = ex.alloc_bytes(4096), out = ex.alloc_bytes(65536);
    new Uint8Array(ex.memory.buffer).set(json, doc);
    const n = ex.compile_program(doc, json.length, RATE, 4, IR, -1, out, 65536, ops, 1024, meta);
    const bytes = new Uint8Array(ex.memory.buffer, out, n).slice(), v = new DataView(bytes.buffer);
    const count = v.getUint32(12, true), list = [];
    for (let i = 0; i < count; i++) {
      const at = 48 + 32 * i, first = v.getUint32(at + 8, true), size = v.getUint32(at + 12, true);
      list.push(Array.from({ length: size }, (_, k) => v.getFloat64(48 + 32 * count + 8 * (first + k), true)));
    }
    for (const [p, size] of [[doc, json.length], [meta, 40], [ops, 4096], [out, 65536]]) ex.free_bytes(p, size);
    return { bytes, list };
  };
  let seed = 7;
  const noise = () => { seed = (Math.imul(seed, 1664525) + 1013904223) >>> 0; return seed / 2147483648 - 1; };
  const chain = structuredClone(CHAIN);
  let program = compile(chain);
  const ir = ex.ir_reserve(4 * IR), irs = new Float32Array(ex.memory.buffer, ir, 4 * IR);
  for (let i = 0; i < irs.length; i++) irs[i] = noise() * 0.1 * Math.exp(-(i % IR) / 900);
  new Uint8Array(ex.memory.buffer).set(program.bytes, ex.program_ptr());
  ex.set_host_block(0);
  if (ex.load_program(program.bytes.length)) throw new Error("load_program");
  const frames = 6 * RATE, stride = ex.max_frames(), result = new Float32Array(2 * frames);
  // Until 2.5.1 a tilt ramp of 240 frames started over in every block, so shorter ones differ.
  const todo = EDITS.filter(([at]) => block >= 240 || (at !== 1.5 && at !== 1.6));
  for (let at = 0; at < frames; at += block) {
    while (todo.length && todo[0][0] * RATE <= at) {
      const change = todo.shift()[1];
      if (!change) { ex.reset(); continue; }
      change(chain);
      const next = compile(chain);
      next.list.forEach((values, op) => {
        if (values.every((x, k) => Object.is(x, program.list[op][k]))) return;
        new Float64Array(ex.memory.buffer, ex.patch_ptr(), values.length).set(values);
        if (ex.patch_params(op, 0, ex.patch_ptr(), values.length)) throw new Error("patch");
      });
      program = next;
    }
    const n = Math.min(block, frames - at), mem = new Float32Array(ex.memory.buffer);
    const [i, o] = [ex.staging_in_ptr() >> 2, ex.staging_out_ptr() >> 2];
    for (let f = 0; f < n; f++) {
      const on = quiet((at + f) / RATE) ? 0 : 0.4, low = Math.sin((at + f) * 0.004);
      mem[i + f] = on * (low + noise()); mem[i + stride + f] = on * (noise() - low);
    }
    ex.process(ex.staging_in_ptr(), ex.staging_out_ptr(), n);
    for (let f = 0; f < n; f++) { result[at + f] = mem[o + f]; result[frames + at + f] = mem[o + stride + f]; }
  }
  return result;
}

let failed = 0;
for (const block of [128, 256, 512, 2048, 61]) for (const relaxed of [0, 1]) {
  const [a, b] = await Promise.all([run(oldPath, block, relaxed), run(newPath, block, relaxed)]);
  let error = 0, power = 0, worst = 0, at = 0;
  for (let i = 0; i < a.length; i++) {
    const d = Math.abs(a[i] - b[i]);
    error += d * d; power += a[i] * a[i];
    if (d > worst) { worst = d; at = i; }
  }
  const db = 10 * Math.log10(error / power + 1e-40), ok = db <= -100 && power > 100;
  failed += !ok;
  console.log(ok ? "PASS" : "FAIL", `block ${block}${relaxed ? " relaxed" : ""}: ${db.toFixed(1)} dB, worst ${worst.toExponential(1)} at ${((at % (a.length / 2)) / RATE).toFixed(3)} s`);
}
process.exit(failed ? 1 : 0);
