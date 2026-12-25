// briq core golden validation.
//
// Runs every case captured by tests/effetune-probe.py (the reference engine's
// impulse/noise renders) through the briq WASM core and reports the null
// residual. Gate: -80 dB rel RMS and 1e-6 max abs diff.
//
// Usage: node tests/briq.mjs [--scalar] [--max-residual-db -80] [--max-abs 1e-6]
import fs from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { createRequire } from "node:module";

const require = createRequire(import.meta.url);
// Program compilation lives in the briq core (compile_program export);
// byte-parity vs the former JS compiler is gated by tests/briq-compiler.mjs.

const ROOT = path.dirname(path.dirname(fileURLToPath(import.meta.url)));
const GOLDEN = path.join(ROOT, "tests", "effetune-golden.json");
const IMPULSE_AT = 2048;

const args = process.argv.slice(2);
const scalar = args.includes("--scalar");
const numArg = (name, def) => {
  const i = args.indexOf(name);
  return i >= 0 ? Number(args[i + 1]) : def;
};
const MAX_RESIDUAL_DB = numArg("--max-residual-db", -80);
const MAX_ABS = numArg("--max-abs", 1e-6);
const CASE_FILTER = (() => { const i = args.indexOf("--case"); return i >= 0 ? args[i + 1] : null; })();

const b64dec = (s) => {
  const b = Buffer.from(s, "base64");
  return new Float32Array(b.buffer.slice(b.byteOffset, b.byteOffset + b.byteLength));
};

function noiseChannel(ch, len) {
  let seed = 1234567 + ch * 7919;
  const out = new Float32Array(len);
  for (let i = 0; i < len; i++) {
    seed = (seed * 1103515245 + 12345) & 0x7fffffff;
    out[i] = (seed / 0x40000000 - 1) * 0.3;
  }
  return out;
}

function inputSignal(signal, ch, len) {
  if (signal === "noise") return noiseChannel(ch, len);
  const out = new Float32Array(len);
  if (IMPULSE_AT < len) out[IMPULSE_AT] = 1.0;
  return out;
}

async function main() {
  const golden = JSON.parse(fs.readFileSync(GOLDEN, "utf8"));
  const wasmPath = path.join(ROOT, "vendor", "briq", "briq-simd.wasm"); // SIMD-only (--scalar accepted, ignored)
  const bytes = fs.readFileSync(wasmPath);
  const { instance } = await WebAssembly.instantiate(bytes, {});
  const ex = instance.exports;
  if (ex.abi_version() !== 1) throw new Error("ABI mismatch");
  if (args.includes("--relaxed")) {
    if (typeof ex.set_relaxed_simd !== "function") throw new Error("--relaxed: core lacks set_relaxed_simd export");
    ex.set_relaxed_simd(1);
    if (ex.relaxed_simd() !== 1) throw new Error("--relaxed: core did not enable relaxed kernels");
  }
  const mem = () => new Uint8Array(ex.memory.buffer);
  const f32 = () => new Float32Array(ex.memory.buffer);

  const irFrames = golden.meta.irFrames;
  const irChannels = golden.meta.irChannels.map(b64dec);
  function compileRust(chainDoc, opts) {
    const json = new TextEncoder().encode(JSON.stringify(chainDoc));
    const docPtr = ex.alloc_bytes(Math.max(8, json.byteLength));
    new Uint8Array(ex.memory.buffer, docPtr, json.byteLength).set(json);
    const metaPtr = ex.alloc_bytes(40);
    const sr = opts.sampleRate ?? 48000, irCh = opts.irChannels ?? 0, irFr = opts.irFrames ?? 0, topo = opts.topology ?? -1;
    let need = ex.compile_program(docPtr, json.byteLength, sr, irCh, irFr, topo, 0, 0, 0, 0, metaPtr);
    if (!(need >= 0)) { ex.free_bytes(docPtr, Math.max(8, json.byteLength)); ex.free_bytes(metaPtr, 40); return null; }
    const meta = new Float64Array(ex.memory.buffer, metaPtr, 5);
    const outPtr = ex.alloc_bytes(Math.max(8, need));
    const got = ex.compile_program(docPtr, json.byteLength, sr, irCh, irFr, topo, outPtr, need, 0, 0, metaPtr);
    const bytesOut = got >= 0 ? new Uint8Array(ex.memory.buffer, outPtr, got).slice() : null;
    ex.free_bytes(docPtr, Math.max(8, json.byteLength));
    ex.free_bytes(metaPtr, 40);
    ex.free_bytes(outPtr, Math.max(8, need));
    if (!bytesOut) return null;
    return { bytes: bytesOut, ir: meta[2] ? { channels: irCh, frames: irFr, latency: meta[3] | 0, topology: meta[4] | 0 } : null };
  }
  let pass = 0;
  let fail = 0;
  const failures = [];
  for (const [id, c] of Object.entries(golden.cases)) {
    if (CASE_FILTER && !id.includes(CASE_FILTER)) continue;
    const prog = compileRust({ version: 1, chain: c.chain }, {
      sampleRate: golden.meta.sampleRate,
      irChannels: irChannels.length,
      irFrames,
      topology: 3
    });
    if (!prog) {
      console.log(`${id.padEnd(22)} SKIP (unsupported chain)`);
      continue;
    }
    if (prog.ir) {
      const ptr = ex.ir_reserve(irChannels.length * irFrames);
      if (!ptr) throw new Error("IR staging allocation failed");
      const dst = f32().subarray(ptr / 4, ptr / 4 + irChannels.length * irFrames);
      for (let ch = 0; ch < irChannels.length; ch++) dst.set(irChannels[ch], ch * irFrames);
    }
    mem().set(prog.bytes, ex.program_ptr());
    const st = ex.load_program(prog.bytes.length);
    if (st !== 0) {
      console.log(`${id.padEnd(22)} FAIL load_program=${st}`);
      fail++;
      failures.push(id);
      continue;
    }
    const lat = ex.latency_samples();
    if (lat !== c.latency) {
      console.log(`${id.padEnd(22)} FAIL latency got=${lat} want=${c.latency}`);
      fail++;
      failures.push(id);
      continue;
    }
    const n = c.frames;
    const inL = inputSignal(c.signal, 0, n);
    const inR = inputSignal(c.signal, 1, n);
    const outL = new Float32Array(n);
    const outR = new Float32Array(n);
    const IN_PTR = ex.staging_in_ptr();
    const OUT_PTR = ex.staging_out_ptr();
    const STRIDE = ex.max_frames();
    const staged = f32();
    for (let off = 0; off < n; off += STRIDE) {
      const count = Math.min(STRIDE, n - off);
      for (let ch = 0; ch < 2; ch++) {
        const base = (ch === 0 ? inL : inR);
        for (let i = 0; i < count; i++) staged[(IN_PTR >> 2) + ch * STRIDE + i] = base[off + i];
      }
      ex.process(IN_PTR, OUT_PTR, count);
      for (let ch = 0; ch < 2; ch++) {
        const base = ch === 0 ? outL : outR;
        for (let i = 0; i < count; i++) base[off + i] = staged[(OUT_PTR >> 2) + ch * STRIDE + i];
      }
    }
    const ref = [b64dec(c.ch[0]), b64dec(c.ch[1])];
    let ss = 0, bs = 0, mx = 0;
    for (let ch = 0; ch < 2; ch++) {
      const got = ch === 0 ? outL : outR;
      for (let i = 0; i < n; i++) {
        const d = ref[ch][i] - got[i];
        ss += d * d;
        bs += ref[ch][i] * ref[ch][i];
        mx = Math.max(mx, Math.abs(d));
      }
    }
    const rms = Math.sqrt(ss / (2 * n));
    const brms = Math.sqrt(bs / (2 * n));
    const rel = rms > 0 && brms > 0 ? 20 * Math.log10(rms / brms) : rms === 0 ? -Infinity : 0;
    const ok = rel <= MAX_RESIDUAL_DB && mx <= MAX_ABS;
    if (ok) pass++;
    else {
      fail++;
      failures.push(id);
    }
    console.log(`${id.padEnd(22)} ${ok ? "PASS" : "FAIL"} rel=${rel.toFixed(2).padStart(8)} dB maxAbs=${mx.toExponential(2)}`);
  }
  console.log(`\n${pass} pass, ${fail} fail (gate: rel <= ${MAX_RESIDUAL_DB} dB, maxAbs <= ${MAX_ABS})`);
  if (failures.length) console.log("failures:", failures.join(", "));
  process.exit(fail === 0 ? 0 : 1);
}

main().catch((e) => {
  console.error(e);
  process.exit(1);
});
