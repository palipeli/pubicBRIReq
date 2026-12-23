// briq core kernel benchmark (Node WebAssembly, no browser noise).
//
// Measures raw `process(in, out, 128)` time and linear memory for the golden
// reference chains. Each quantum restores a fresh 2 x 128 noise block into the
// core's input staging (same work the worklet bridge does per block), so
// "separate" and "inplace" are directly comparable. Does not measure the
// AudioWorklet JS bridge or browser scheduling; use tests/engine-benchmark.py
// and tests/process-usage.py for whole-engine/process figures.
//
// Usage: node tests/briq-bench.mjs [--wasm file.wasm[,file2.wasm]] [--reps 9]
//                                 [--quanta 2000] [--out result.json]
import fs from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { createRequire } from "node:module";

const require = createRequire(import.meta.url);
const { compileBriqProgram } = require("../js/briq-program.js");
const ROOT = path.dirname(path.dirname(fileURLToPath(import.meta.url)));
const GOLDEN = JSON.parse(fs.readFileSync(path.join(ROOT, "tests", "effetune-golden.json"), "utf8"));

const argv = process.argv.slice(2);
const arg = (name, def) => {
  const i = argv.indexOf(name);
  return i >= 0 ? argv[i + 1] : def;
};
const wasmPaths = (arg("--wasm", path.join(ROOT, "vendor", "briq", "briq-simd.wasm"))).split(",").map((s) => path.resolve(s));
const reps = Number(arg("--reps", 9));
const quanta = Number(arg("--quanta", 2000));
const outPath = arg("--out", null);

const b64dec = (s) => {
  const b = Buffer.from(s, "base64");
  return new Float32Array(b.buffer.slice(b.byteOffset, b.byteOffset + b.byteLength));
};
const irChannels = GOLDEN.meta.irChannels.map(b64dec);
const irFrames = GOLDEN.meta.irFrames;

const WORKLOADS = [
  ["full", "full_chain_noise"],
  ["peq", "peq_15pk"],
  ["ir_l1024", "ir_lt1024"],
  ["ir_l0", "ir_lt0"]
];

function loadProgram(ex, prog, label) {
  if (prog.ir) {
    const ptr = ex.ir_reserve(irChannels.length * irFrames);
    if (!ptr) throw new Error("IR staging allocation failed");
    const f32 = new Float32Array(ex.memory.buffer);
    for (let c = 0; c < irChannels.length; c++) f32.set(irChannels[c], ptr / 4 + c * irFrames);
  }
  new Uint8Array(ex.memory.buffer).set(prog.bytes, ex.program_ptr());
  const st = ex.load_program(prog.bytes.length);
  if (st !== 0) throw new Error(`${label}: load_program=${st}`);
}

async function prepare(wasmPath) {
  const bytes = fs.readFileSync(wasmPath);
  const { instance } = await WebAssembly.instantiate(bytes, {});
  const ex = instance.exports;
  if (ex.abi_version() !== 1) throw new Error(`${wasmPath}: ABI mismatch`);
  const programs = {};
  for (const [name, caseId] of WORKLOADS) {
    const c = GOLDEN.cases[caseId];
    const prog = compileBriqProgram({ version: 1, chain: c.chain }, {
      sampleRate: GOLDEN.meta.sampleRate,
      irChannels: irChannels.length,
      irFrames,
      topology: 3
    });
    if (!prog) throw new Error(`${caseId}: compile failed`);
    loadProgram(ex, prog, caseId);
    programs[name] = { bytes: prog.bytes, ir: prog.ir, latency: ex.latency_samples() };
  }
  // Fresh 2 x 128 noise block restored before every quantum in both modes.
  const inBlock = new Float32Array(256);
  let seed = 1234567;
  for (let i = 0; i < inBlock.length; i++) {
    seed = (seed * 1103515245 + 12345) & 0x7fffffff;
    inBlock[i] = (seed / 0x40000000 - 1) * 0.3;
  }
  return {
    wasmPath, bytes, ex, programs, inBlock,
    memBytes: ex.memory.buffer.byteLength,
    load(name) { return this.ex.load_program(programs[name].bytes.length); }
  };
}

async function main() {
  const engines = [];
  for (const p of wasmPaths) engines.push(await prepare(p));
  const results = {};
  for (const e of engines) results[e.wasmPath] = {};
  const MODES = [["separate", false], ["inplace", true]];
  // Alternate engine and mode order per repetition to cancel host/order drift.
  for (let r = 0; r < reps; r++) {
    const repEngines = r % 2 === 0 ? engines : [...engines].slice().reverse();
    const repModes = r % 2 === 0 ? MODES : [...MODES].slice().reverse();
    for (const [name] of WORKLOADS) {
      for (const [mode, inplace] of repModes) {
        for (const e of repEngines) {
          loadProgram(e.ex, e.programs[name], name);
          const f32 = new Float32Array(e.ex.memory.buffer);
          const IN = e.ex.staging_in_ptr();
          const OUT = inplace ? IN : e.ex.staging_out_ptr();
          const inBase = IN >> 2;
          // Warmup then timed batch. Both modes restore the same fresh input
          // block per quantum; in-place additionally lets the core skip its
          // internal input copy.
          for (let i = 0; i < 64; i++) {
            f32.set(e.inBlock, inBase);
            e.ex.process(IN, OUT, 128);
          }
          const t0 = performance.now();
          for (let i = 0; i < quanta; i++) {
            f32.set(e.inBlock, inBase);
            e.ex.process(IN, OUT, 128);
          }
          const ms = performance.now() - t0;
          (results[e.wasmPath][`${name}:${mode}`] ||= []).push(ms);
        }
      }
    }
  }
  const median = (a) => { const s = [...a].sort((x, y) => x - y); return s[Math.floor(s.length / 2)]; };
  const out = {
    reps, quanta, sampleRate: GOLDEN.meta.sampleRate, irFrames,
    inputRestorePerQuantum: true,
    engines: {}
  };
  for (const e of engines) {
    const rel = path.relative(ROOT, e.wasmPath) || e.wasmPath;
    out.engines[rel] = {
      wasmBytes: e.bytes.length,
      wasmMemoryBytesAfterLoad: e.memBytes,
      workloads: {}
    };
    for (const [name] of WORKLOADS) {
      out.engines[rel].workloads[name] = {};
      for (const [mode] of MODES) {
        const ms = median(results[e.wasmPath][`${name}:${mode}`]);
        out.engines[rel].workloads[name][mode] = {
          usPerQuantum: +(ms * 1000 / quanta).toFixed(2),
          realtimePercentAt48k: +(100 * ms / (quanta * 128 / 48000 * 1000)).toFixed(2),
          medianBatchMs: +ms.toFixed(2)
        };
      }
    }
  }
  const json = JSON.stringify(out, null, 2);
  if (outPath) fs.writeFileSync(path.resolve(outPath), json + "\n");
  console.log(json);
}

main().catch((e) => { console.error(e); process.exit(1); });
