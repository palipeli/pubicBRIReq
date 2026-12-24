#!/usr/bin/env node
// upmix71 core benchmark: same deterministic IR/params/inputs through old
// (ABI4 baseline, tests/upmix71-baseline/) and new (ABI5 vendor/) cores.
// Measures process() throughput per 128-frame quantum, load_ir time,
// instantiate time/memory, and binary size. Node-instantiated WASM is a
// relative proxy; owner Task Manager numbers remain authority for CPU.
// Run: node tests/upmix71-bench.mjs [--taps=1024,8192,26424] [--only=old128,new512]
import { readFileSync, existsSync, statSync } from "node:fs";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";

const ROOT = join(dirname(fileURLToPath(import.meta.url)), "..");
const SR = 48000, SPK = 8, SLOTS = 8, PATHS = 16, MAXTAPS = 65536;
const args = Object.fromEntries(process.argv.slice(2).map((a) => {
  const [k, v] = a.replace(/^--/, "").split("="); return [k, v ?? true];
}));
const TAPS_LIST = (args.taps ? String(args.taps).split(",") : ["1024", "8192", "26424"]).map(Number);
const ONLY = args.only ? String(args.only).split(",") : null;

const CORES = [
  ["old128", "tests/upmix71-baseline/upmix71.wasm"],
  ["old512", "tests/upmix71-baseline/upmix71-512.wasm"],
  ["new128simd", "vendor/upmix71/upmix71-128simd.wasm"],
  ["new512", "vendor/upmix71/upmix71-512.wasm"],
].filter(([name]) => !ONLY || ONLY.includes(name));

function makeRng(seed) {
  let s = seed;
  return () => { s = (s * 1103515245 + 12345) & 0x7fffffff; return s / 0x40000000 - 1; };
}
function genIrs(taps, { zeroPathsFrom = Infinity } = {}) {
  const rnd = makeRng(99991);
  const irs = new Float32Array(PATHS * taps);
  const decay = Math.max(300, taps / 6); // tail spans the IR: partitions stay active (stress case, not the core-test decay)
  for (let p = 0; p < PATHS; p++) {
    if (p >= zeroPathsFrom) continue;
    for (let k = 0; k < taps; k++) irs[p * taps + k] = rnd() * Math.exp(-k / decay) * 0.35;
    irs[p * taps + ((p * 37) % 200)] += 0.8 - 0.03 * p;
  }
  return irs;
}
const COEFFS_B = [[0.62,0],[0,0.62],[0.44,0.44],[0,0],[0.44,-0.44],[-0.44,0.44],[0.31,-0.31],[-0.31,0.31]];
function paramsFor(mode, taps) {
  const p = new Float32Array(128);
  if (mode === "collapsed") {
    p[0] = 1; p[8 + 1] = 1;
    for (let s = 0; s < 8; s++) p[64 + s] = s < 2 ? 1 : 0;
  } else if (mode === "expandedB") {
    COEFFS_B.forEach((c, s) => { p[s * 8] = c[0]; p[s * 8 + 1] = c[1]; });
    for (let s = 0; s < 8; s++) p[64 + s] = 1;
  } else { // true71: identity + C+SUB (slot3 -> center row)
    for (const s of [0, 1, 4, 5, 6, 7]) p[s * 8 + s] = 1;
    p[2 * 8 + 2] = 1; p[2 * 8 + 3] = 1;
    for (let s = 0; s < 8; s++) p[64 + s] = 1;
    p[72 + 6] = 10; p[72 + 7] = 10;
  }
  p[80] = 0.50119; p[81] = 1; p[82] = taps; // exact profile: deterministic bench
  return p;
}

async function makeInstance(relPath) {
  const bytes = readFileSync(join(ROOT, relPath));
  const t0 = performance.now();
  const { instance } = await WebAssembly.instantiate(bytes, {});
  const instMs = performance.now() - t0;
  const ex = instance.exports;
  return { ex, abi: ex.abi_version(), bytes: bytes.length, instMs, part: ex.partition_size() };
}
function mem32Of(ex) { return new Float32Array(ex.memory.buffer); }
function uploadTables(ex) { // ABI4 only
  const mem = mem32Of(ex); const memU = new Uint32Array(ex.memory.buffer);
  const fftN = ex.fft_n(); const bits = Math.log2(fftN);
  const rev = new Uint32Array(fftN), tw = new Float32Array(fftN);
  for (let i = 0; i < fftN; i++) { let r = 0, x = i; for (let b = 0; b < bits; b++) { r = (r << 1) | (x & 1); x >>= 1; } rev[i] = r; }
  for (let k = 0; k < fftN / 2; k++) { const a = -2 * Math.PI * k / fftN; tw[2 * k] = Math.cos(a); tw[2 * k + 1] = Math.sin(a); }
  memU.set(rev, ex.rev_ptr() / 4); mem32Of(ex).set(tw, ex.tw_ptr() / 4);
  void mem;
}
function uploadIrs(inst, irs, taps) {
  const ex = inst.ex;
  if (inst.abi >= 5) {
    const ptr = ex.ir_reserve(PATHS * taps);
    if (!ptr) throw new Error("ir_reserve returned null");
    new Float32Array(ex.memory.buffer, ptr, PATHS * taps).set(irs);
  } else {
    uploadTables(ex);
    const upload = new Float32Array(PATHS * MAXTAPS);
    for (let p = 0; p < PATHS; p++) upload.set(irs.subarray(p * taps, (p + 1) * taps), p * MAXTAPS);
    mem32Of(ex).set(upload, ex.irbuf_ptr() / 4);
  }
}
function median(a) { const s = [...a].sort((x, y) => x - y); return s[Math.floor(s.length / 2)]; }

async function benchOne(name, relPath, mode, taps) {
  const inst = await makeInstance(relPath);
  const ex = inst.ex;
  const memAtInstantiate = ex.memory.buffer.byteLength;
  const irs = genIrs(taps, { zeroPathsFrom: mode === "collapsed" ? 4 : Infinity });
  const params = paramsFor(mode, taps);
  uploadIrs(inst, irs, taps);
  ex.init(SR);
  mem32Of(ex).set(params, ex.params_ptr() / 4);
  const tLoad0 = performance.now();
  ex.load_ir();
  const loadMs = performance.now() - tLoad0;
  const memAfterLoad = ex.memory.buffer.byteLength;
  // Fixed input block in staging (core never modifies input slots).
  const st = ex.staging_ptr() / 4, mf = ex.max_frames();
  const mem = mem32Of(ex);
  const rnd = makeRng(13579);
  for (let c = 0; c < SLOTS; c++) {
    const blk = new Float32Array(128);
    for (let i = 0; i < 128; i++) blk[i] = rnd() * 0.3;
    mem.set(blk, st + c * mf);
  }
  const base = ex.staging_ptr();
  const call = () => ex.process(base, base + 8 * mf * 4, base + 9 * mf * 4, 128);
  for (let i = 0; i < 50; i++) call(); // warmup
  const batches = [];
  const BATCH = 200, REPS = 7;
  for (let r = 0; r < REPS; r++) {
    const t0 = performance.now();
    for (let i = 0; i < BATCH; i++) call();
    batches.push((performance.now() - t0) / BATCH * 1000); // us per quantum
  }
  const usPerQuantum = median(batches);
  const rtPct = usPerQuantum / (128 / SR * 1e6) * 100;
  return {
    core: name, mode, taps, part: inst.part, abi: inst.abi,
    usPerQuantum: +usPerQuantum.toFixed(1), rtPct: +rtPct.toFixed(2),
    loadMs: +loadMs.toFixed(2), instMs: +inst.instMs.toFixed(2),
    memInstMB: +(memAtInstantiate / 1048576).toFixed(2),
    memLoadMB: +(memAfterLoad / 1048576).toFixed(2),
    wasmKB: +(inst.bytes / 1024).toFixed(1),
  };
}

const rows = [];
for (const taps of TAPS_LIST) {
  for (const mode of ["collapsed", "expandedB", "true71"]) {
    for (const [name, rel] of CORES) {
      if (!existsSync(join(ROOT, rel))) { console.log(`(skip missing ${rel})`); continue; }
      rows.push(await benchOne(name, rel, mode, taps));
    }
  }
}
console.log("core     mode        taps   part    us/q     %RT   load_ms inst_ms  memI_MB memL_MB wasmKB");
for (const r of rows) {
  console.log(`${r.core.padEnd(9)}${r.mode.padEnd(12)}${String(r.taps).padEnd(7)}${String(r.part).padEnd(8)}${String(r.usPerQuantum).padEnd(9)}${String(r.rtPct).padEnd(6)}${String(r.loadMs).padEnd(8)}${String(r.instMs).padEnd(8)}${String(r.memInstMB).padEnd(8)}${String(r.memLoadMB).padEnd(8)}${r.wasmKB}`);
}
// Speedups vs old128/old512 per scenario
console.log("\nspeedup vs old (x):");
for (const taps of TAPS_LIST) for (const mode of ["collapsed", "expandedB", "true71"]) {
  const g = Object.fromEntries(rows.filter((r) => r.taps === taps && r.mode === mode).map((r) => [r.core, r.usPerQuantum]));
  const fmt = (a, b) => (g[a] && g[b]) ? (g[a] / g[b]).toFixed(2) : "—";
  console.log(`taps=${taps} ${mode.padEnd(12)} new128/old128=${fmt("old128", "new128")}  new128simd/old128=${fmt("old128", "new128simd")}  new512/old512=${fmt("old512", "new512")}`);
}
if (args.json) console.log("\n" + JSON.stringify(rows));
