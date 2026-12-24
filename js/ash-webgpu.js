/**
 * WebGPU path for the two heavy ASH stages of js/ash-synthesis.js: the integrated
 * diffuse-field calibration and the export peak scan. Optional accelerator —
 * any missing feature, validation error or device loss leaves the ash-core
 * WASM workers in charge.
 *
 * Calibration: the LF high-pass turns a 256-sample HRIR cell into 256 samples
 * plus a sum of a few fixed decaying modes, both linear in the cell. Pass 1
 * applies that map; pass 2 does the zero-pruned 65536-point real FFT
 * (k = 256 q + r: one 256-point FFT per r), adds the modes' closed-form
 * spectra and the room, and sums dB per elevation; pass 3 averages.
 *
 * Peak: samples < 1024 are convolved with the EQ exactly for every direction;
 * all later samples must be provably below that peak (Cauchy-Schwarz),
 * otherwise peak() returns null and the workers do the scan.
 */
const ashWebGpu = (() => {
  const N = 65536, H = 32769, NAZ = 72, NS = 256, NH = 1024, BLOCKS = 512;
  const ROOM_EXTRA = 2 * (NH + BLOCKS); // per group: see room_base_spec
  let gpu = null; // { device, twiddles, pipelines, models, grid, last }
  let starting = null;

  const applyWgsl = (nb) => `
struct U { g: f32, elevs: u32, elevStep: u32, hasRoom: u32 };
@group(0) @binding(0) var<uniform> u: U;
@group(0) @binding(1) var<storage, read> cells: array<f32>;
@group(0) @binding(2) var<storage, read> map: array<f32>;
@group(0) @binding(3) var<storage, read_write> y: array<f32>;
const R = ${NS + nb}u;
@compute @workgroup_size(64) fn main(@builtin(global_invocation_id) id: vec3u) {
  if (id.x >= R) { return; }
  let src = (id.y / 144u) * u.elevStep * 144u + id.y % 144u;
  var s = 0.0;
  for (var k = 0u; k < 256u; k++) { s += map[id.x * 256u + k] * cells[src * 256u + k]; }
  y[id.y * R + id.x] = s * u.g;
}`;

  const spectrumWgsl = (nb) => `
struct U { g: f32, elevs: u32, elevStep: u32, hasRoom: u32 };
@group(0) @binding(0) var<uniform> u: U;
@group(0) @binding(1) var<storage, read> y: array<f32>;
@group(0) @binding(2) var<storage, read> tw: array<vec2f>;
@group(0) @binding(3) var<storage, read> modes: array<vec2f>;
@group(0) @binding(4) var<storage, read> room: array<vec2f>;
@group(0) @binding(5) var<storage, read> group: array<u32>;
@group(0) @binding(6) var<storage, read_write> sums: array<f32>;
const R = ${NS + nb}u;
const NB = ${nb}u;
var<workgroup> A: array<vec2f, 256>;
var<workgroup> B: array<vec2f, 256>;
fn cmul(a: vec2f, b: vec2f) -> vec2f { return vec2f(a.x * b.x - a.y * b.y, a.x * b.y + a.y * b.x); }
fn fft4(v: ptr<function, array<vec2f, 4>>) {
  let a = (*v)[0] + (*v)[2]; let b = (*v)[0] - (*v)[2];
  let c = (*v)[1] + (*v)[3]; let d = (*v)[1] - (*v)[3];
  let e = vec2f(d.y, -d.x);
  (*v)[0] = a + c; (*v)[1] = b + e; (*v)[2] = a - c; (*v)[3] = b - e;
}
@compute @workgroup_size(64)
fn main(@builtin(local_invocation_id) l: vec3u, @builtin(workgroup_id) w: vec3u) {
  let j = l.x; let r = w.x; let ei = w.y;
  var t0: array<vec2f, 4>; var t1: array<vec2f, 4>; var t2: array<vec2f, 4>; var t3: array<vec2f, 4>;
  var bin: array<u32, 4>; var cj: array<f32, 4>;
  var mode: array<array<vec2f, ${Math.max(nb, 1)}>, 4>;
  for (var i = 0u; i < 4u; i++) {
    t0[i] = tw[((j + 64u * i) * r) & 65535u];
    t1[i] = tw[(i * (j % 4u) * 4096u) & 65535u];
    t2[i] = tw[(i * (j % 16u) * 1024u) & 65535u];
    t3[i] = tw[(i * j * 256u) & 65535u];
    let k = 256u * (j + 64u * i) + r;
    bin[i] = select(k, 65536u - k, k > 32768u);
    cj[i] = select(1.0, -1.0, k > 32768u);
    for (var b = 0u; b < NB; b++) { mode[i][b] = modes[b * ${H}u + bin[i]] * vec2f(1.0, cj[i]); }
  }
  let o1 = (j / 4u) * 16u + j % 4u;
  let o2 = (j / 16u) * 64u + j % 16u;
  var acc: array<f32, 4>;
  var rm: array<array<vec2f, 4>, 2>;
  var cur = 0xffffffffu;
  for (var az = 0u; az < ${NAZ}u; az++) {
    if (u.hasRoom == 1u && group[az] != cur) {
      cur = group[az];
      for (var e = 0u; e < 2u; e++) {
        for (var i = 0u; i < 4u; i++) { rm[e][i] = room[(cur * 2u + e) * ${H}u + bin[i]] * vec2f(1.0, cj[i]); }
      }
    }
    for (var e = 0u; e < 2u; e++) {
      let base = ((ei * ${NAZ}u + az) * 2u + e) * R;
      var v: array<vec2f, 4>;
      for (var i = 0u; i < 4u; i++) { v[i] = t0[i] * y[base + j + 64u * i]; }
      fft4(&v);
      for (var i = 0u; i < 4u; i++) { A[j * 4u + i] = v[i]; }
      workgroupBarrier();
      for (var i = 0u; i < 4u; i++) { v[i] = cmul(A[j + 64u * i], t1[i]); }
      fft4(&v);
      for (var i = 0u; i < 4u; i++) { B[o1 + 4u * i] = v[i]; }
      workgroupBarrier();
      for (var i = 0u; i < 4u; i++) { v[i] = cmul(B[j + 64u * i], t2[i]); }
      fft4(&v);
      for (var i = 0u; i < 4u; i++) { A[o2 + 16u * i] = v[i]; }
      workgroupBarrier();
      for (var i = 0u; i < 4u; i++) { v[i] = cmul(A[j + 64u * i], t3[i]); }
      workgroupBarrier();
      fft4(&v);
      for (var i = 0u; i < 4u; i++) {
        var s = v[i];
        for (var b = 0u; b < NB; b++) { s += y[base + 256u + b] * mode[i][b]; }
        if (u.hasRoom == 1u) { s += rm[e][i]; }
        acc[i] += 3.010299956639812 * log2(max(dot(s, s), 1e-24));
      }
    }
  }
  for (var i = 0u; i < 4u; i++) {
    if (cj[i] > 0.0 || (r != 0u && r != 128u)) { sums[ei * ${H}u + bin[i]] = acc[i]; }
  }
}`;

  const averageWgsl = `
struct U { g: f32, elevs: u32, elevStep: u32, hasRoom: u32 };
@group(0) @binding(0) var<uniform> u: U;
@group(0) @binding(1) var<storage, read> sums: array<f32>;
@group(0) @binding(2) var<storage, read_write> avg: array<f32>;
@compute @workgroup_size(64) fn main(@builtin(global_invocation_id) id: vec3u) {
  if (id.x >= ${H}u) { return; }
  var s = 0.0;
  for (var e = 0u; e < u.elevs; e++) { s += sums[e * ${H}u + id.x] / 144.0; }
  avg[id.x] = s / f32(u.elevs);
}`;

  // Output per direction/ear: peak over samples < limit, |x|^2 over samples
  // 0..256 and 256..1024, and a bound on |x|_2 beyond 1024.
  const peakWgsl = (nb) => `
struct U { limit: u32, hasRoom: u32, a: u32, b: u32 };
struct Item { cell: u32, room: u32 };
@group(0) @binding(0) var<uniform> u: U;
@group(0) @binding(1) var<storage, read> y: array<f32>;
@group(0) @binding(2) var<storage, read> tails: array<f32>;
@group(0) @binding(3) var<storage, read> eq: array<f32>;
@group(0) @binding(4) var<storage, read> room: array<f32>;
@group(0) @binding(5) var<storage, read> items: array<Item>;
@group(0) @binding(6) var<storage, read_write> result: array<vec4f>;
const R = ${NS + nb}u;
const NB = ${nb}u;
var<workgroup> X: array<f32, ${NH}>;
var<workgroup> E: array<f32, ${NH}>;
var<workgroup> M: array<vec4f, 128>;
@compute @workgroup_size(128)
fn main(@builtin(local_invocation_index) l: u32, @builtin(workgroup_id) w: vec3u) {
  let it = items[w.x];
  let base = it.cell * R;
  var m = vec4f(0.0);
  for (var q = 0u; q < 8u; q++) {
    let n = l + 128u * q;
    E[n] = eq[n];
    var v = 0.0;
    if (n < 256u) {
      v = y[base + n];
      m.y += v * v;
    } else {
      for (var b = 0u; b < NB; b++) { v += y[base + 256u + b] * tails[b * 768u + n - 256u]; }
      m.z += v * v;
    }
    X[n] = v;
  }
  if (l == 0u) {
    for (var b = 0u; b < NB; b++) { m.w += abs(y[base + 256u + b]) * tails[NB * 768u + b]; }
  }
  workgroupBarrier();
  for (var q = 0u; q < 8u; q++) {
    let n = l + 128u * q;
    if (n >= u.limit) { break; }
    var s = 0.0;
    for (var k = 0u; k <= n; k++) { s += E[k] * X[n - k]; }
    if (u.hasRoom == 1u) { s += room[it.room * ${NH}u + n]; }
    m.x = max(m.x, abs(s));
  }
  M[l] = m;
  workgroupBarrier();
  if (l == 0u) {
    var t = vec4f(0.0);
    for (var i = 0u; i < 128u; i++) { t = vec4f(max(t.x, M[i].x), t.yzw + M[i].yzw); }
    result[w.x] = t;
  }
}`;

  function upload(data, usage = GPUBufferUsage.STORAGE) {
    const b = gpu.device.createBuffer({ size: Math.max(16, data.byteLength), usage: usage | GPUBufferUsage.COPY_DST });
    gpu.device.queue.writeBuffer(b, 0, data);
    return b;
  }

  function pipelines(nb) {
    if (!gpu.pipelines.has(nb)) {
      const make = (code) => gpu.device.createComputePipelineAsync({
        layout: "auto", compute: { module: gpu.device.createShaderModule({ code }), entryPoint: "main" }
      });
      const p = Promise.all([applyWgsl(nb), spectrumWgsl(nb), averageWgsl, peakWgsl(nb)].map(make));
      p.catch(() => gpu && gpu.pipelines.delete(nb));
      gpu.pipelines.set(nb, p);
    }
    return gpu.pipelines.get(nb);
  }

  function start() {
    if (gpu || starting || typeof navigator === "undefined" || !navigator.gpu || typeof GPUBufferUsage === "undefined") return starting;
    starting = (async () => {
      const adapter = await navigator.gpu.requestAdapter({ powerPreference: "high-performance" });
      if (!adapter || adapter.isFallbackAdapter || adapter.info?.isFallbackAdapter) return;
      const device = await adapter.requestDevice();
      const tw = new Float32Array(2 * N);
      for (let k = 0; k < N; k++) {
        const a = (-2 * Math.PI * k) / N;
        tw[2 * k] = Math.cos(a);
        tw[2 * k + 1] = Math.sin(a);
      }
      gpu = { device, pipelines: new Map(), models: new Map(), grid: null, last: null, ok: false };
      device.lost.then(() => { if (gpu && gpu.device === device) gpu = null; });
      gpu.twiddles = upload(tw);
      // 4 modes = default zero-phase crossover, 0 = no LF extension.
      await Promise.all([pipelines(4), pipelines(0)]);
      if (gpu) gpu.ok = true;
    })().catch((err) => {
      console.warn("WebGPU unavailable, ASH synthesis uses WASM:", err);
      gpu = null;
    });
    return starting;
  }

  // Modal form of the high-pass: y[0..256) = map x, y[256 + i] = sum_b c_b phi_b(i).
  function filterModel(sos, fb) {
    const key = JSON.stringify([sos, fb]);
    if (gpu.models.has(key)) return gpu.models.get(key);
    let model;
    if (!sos) {
      const map = new Float32Array(NS * NS);
      for (let i = 0; i < NS; i++) map[i * (NS + 1)] = 1;
      model = { nb: 0, map: upload(map), spectra: upload(new Float32Array(4)), tails: upload(new Float32Array(4)) };
    } else {
      const poles = []; // one per conjugate pair
      for (const s of sos) {
        const q = s.a1 * s.a1 - 4 * s.a2;
        if (q < 0) poles.push([-s.a1 / 2, Math.sqrt(-q) / 2]);
        else if (s.a2 === 0) poles.push([-s.a1, 0]);
        else poles.push([(-s.a1 + Math.sqrt(q)) / 2, 0], [(-s.a1 - Math.sqrt(q)) / 2, 0]);
      }
      const slowest = Math.min(...poles.map((p) => -Math.log(Math.hypot(...p))));
      const widest = Math.max(...poles.map((p) => Math.hypot(1 - p[0], p[1])));
      const pow = (p, m) => {
        const r = Math.pow(Math.hypot(...p), m), a = Math.atan2(p[1], p[0]) * m;
        return [r * Math.cos(a), r * Math.sin(a)];
      };
      const phi = (m) => poles.flatMap((p) => (p[1] ? pow(p, m) : [pow(p, m)[0]]));
      const nb = phi(1).length;
      const h = new Float64Array(Math.min(N, Math.max(2 * NS, Math.ceil(45 / slowest))));
      h[0] = 1;
      for (const reverse of fb ? [false, true] : [false]) {
        for (const s of sos) {
          let z1 = 0, z2 = 0;
          for (let i = 0; i < h.length; i++) {
            const at = reverse ? h.length - 1 - i : i;
            const x = h[at], y = s.b0 * x + z1;
            z1 = s.b1 * x - s.a1 * y + z2;
            z2 = s.b2 * x - s.a2 * y;
            h[at] = y;
          }
        }
      }
      // Least-squares amplitudes of h[m], m >= 1.
      const stride = Math.max(1, Math.round(0.4 / widest));
      const A = Array.from({ length: nb }, () => new Float64Array(nb + 1));
      for (let i = 0, m = 1; i < 10 * nb && m < h.length; i++, m += stride) {
        const f = phi(m);
        for (let a = 0; a < nb; a++) {
          for (let b = 0; b < nb; b++) A[a][b] += f[a] * f[b];
          A[a][nb] += f[a] * h[m];
        }
      }
      for (let c = 0; c < nb; c++) {
        let p = c;
        for (let i = c; i < nb; i++) if (Math.abs(A[i][c]) > Math.abs(A[p][c])) p = i;
        [A[c], A[p]] = [A[p], A[c]];
        for (let i = 0; i < nb; i++) {
          if (i === c) continue;
          const f = A[i][c] / A[c][c];
          for (let k = c; k <= nb; k++) A[i][k] -= f * A[c][k];
        }
      }
      const amp = A.map((row, i) => row[nb] / row[i]);
      for (let m = 1; m < Math.min(4000, h.length); m += 7) {
        const err = h[m] - phi(m).reduce((s, v, i) => s + v * amp[i], 0);
        if (!(Math.abs(err) < 1e-10)) throw new Error("no accurate modal form for this crossover");
      }
      // Zero-phase filtering mirrors the cell around sample 0.
      const map = new Float32Array((NS + nb) * NS);
      for (let k = 0; k < NS; k++) {
        for (let n = 0; n < NS; n++) map[n * NS + k] = fb ? h[Math.abs(n - k)] + (k ? h[n + k] : 0) : n >= k ? h[n - k] : 0;
        let b = 0;
        for (const p of poles) {
          const z = pow(p, NS - k);
          if (fb && k) pow(p, NS + k).forEach((v, i) => { z[i] += v; });
          if (p[1]) {
            map[(NS + b) * NS + k] = amp[b] * z[0] + amp[b + 1] * z[1];
            map[(NS + b + 1) * NS + k] = amp[b + 1] * z[0] - amp[b] * z[1];
            b += 2;
          } else {
            map[(NS + b) * NS + k] = amp[b] * z[0];
            b++;
          }
        }
      }
      // phi_b(i) delayed by 256 samples: e^{-256jw} / (1 - p e^{-jw}).
      const spectra = new Float32Array(nb * H * 2);
      let b = 0;
      for (const p of poles) {
        for (let k = 0; k < H; k++) {
          const w = (-2 * Math.PI * k) / N;
          const cr = Math.cos(w), ci = Math.sin(w), dr = Math.cos(NS * w), di = Math.sin(NS * w);
          const geo = (pi) => {
            const re = 1 - (p[0] * cr - pi * ci), im = -(p[0] * ci + pi * cr), q = re * re + im * im;
            return [(dr * re + di * im) / q, (di * re - dr * im) / q];
          };
          const u = geo(p[1]), at = (b * H + k) * 2;
          if (p[1]) {
            const v = geo(-p[1]), at2 = at + 2 * H;
            spectra[at] = (u[0] + v[0]) / 2;
            spectra[at + 1] = (u[1] + v[1]) / 2;
            spectra[at2] = (u[1] - v[1]) / 2;
            spectra[at2 + 1] = -(u[0] - v[0]) / 2;
          } else {
            spectra[at] = u[0];
            spectra[at + 1] = u[1];
          }
        }
        b += p[1] ? 2 : 1;
      }
      // Modes over samples 256..1024, then their L2 norms beyond that.
      const tails = new Float32Array(nb * (NH - NS + 1));
      const energy = new Float64Array(nb);
      for (let i = 0; i < NH + 40 / slowest; i++) {
        phi(i).forEach((v, m) => {
          if (i < NH - NS) tails[m * (NH - NS) + i] = v;
          else energy[m] += v * v;
        });
      }
      energy.forEach((e, m) => { tails[nb * (NH - NS) + m] = Math.sqrt(e); });
      model = { nb, map: upload(map), spectra: upload(spectra), tails: upload(tails) };
    }
    if (gpu.models.size >= 4) {
      const [oldest, m] = gpu.models.entries().next().value;
      if (!gpu.last || gpu.last.model !== m) {
        gpu.models.delete(oldest);
        for (const buf of [m.map, m.spectra, m.tails]) buf.destroy();
      }
    }
    gpu.models.set(key, model);
    return model;
  }

  // Room + sub spectra and early samples, from the workers holding the room.
  async function roomData(session, room, lf) {
    const nSec = room.sectorChs ? room.sectorChs.length : 0;
    const n = nSec || (room.customRoomChs ? 2 : lf.subActive ? 1 : 0);
    const spectra = new Float32Array(Math.max(1, n) * 4 * H);
    const extra = new Float32Array(Math.max(1, n) * ROOM_EXTRA);
    const jobs = session.recs.map(() => []);
    if (nSec) {
      // Sectors are sharded by azimuth range; ask the least busy holder.
      const holders = Array.from({ length: nSec }, () => []);
      session.recs.forEach((_, w) => {
        const [a0, a1] = session.azRangeForWorker(w);
        const held = new Set();
        for (let a = a0; a < a1; a++) held.add(ashRoomSectorIdx(a * 5, nSec));
        [...held].sort((x, y) => x - y).forEach((sec, slot) => holders[sec].push([w, slot]));
      });
      holders.map((h, sec) => [h, sec]).sort((x, y) => x[0].length - y[0].length).forEach(([h, sec]) => {
        if (!h.length) return;
        const [w, slot] = h.reduce((best, c) => (jobs[c[0]].length < jobs[best[0]].length ? c : best));
        jobs[w].push([sec, slot]);
      });
    } else {
      for (let g = 0; g < n; g++) jobs[g % jobs.length].push([g, g]);
    }
    const per = 4 * H + ROOM_EXTRA;
    await Promise.all(jobs.map(async (list, w) => {
      if (!list.length) return;
      const { specs } = await ashWorkerCall(session.recs[w], { type: "roomSpecs", groups: list.map((x) => x[1]) });
      list.forEach(([g], i) => {
        spectra.set(specs.subarray(i * per, i * per + 4 * H), g * 4 * H);
        extra.set(specs.subarray(i * per + 4 * H, (i + 1) * per), g * ROOM_EXTRA);
      });
    }));
    const circ = (a, b) => { const x = (((a - b) % 360) + 360) % 360; return Math.min(x, 360 - x); };
    const groupOfAz = Uint32Array.from({ length: NAZ }, (_, a) => (nSec
      ? ashRoomSectorIdx(a * 5, nSec)
      : room.customRoomChs && circ(a * 5, room.flAzDeg) > circ(a * 5, room.frAzDeg) ? 1 : 0));
    return { n, spectra, extra, groupOfAz };
  }

  function encode(encoder, pipeline, buffers, x, y = 1) {
    const pass = encoder.beginComputePass();
    pass.setPipeline(pipeline);
    pass.setBindGroup(0, gpu.device.createBindGroup({
      layout: pipeline.getBindGroupLayout(0),
      entries: buffers.map((buffer, binding) => ({ binding, resource: { buffer } }))
    }));
    pass.dispatchWorkgroups(x, y);
    pass.end();
  }

  // Submit `record(encoder)` and read `size` bytes of the buffer it returns.
  async function submit(size, record) {
    const { device } = gpu;
    device.pushErrorScope("out-of-memory");
    device.pushErrorScope("validation");
    const read = device.createBuffer({ size, usage: GPUBufferUsage.COPY_DST | GPUBufferUsage.MAP_READ });
    const encoder = device.createCommandEncoder();
    encoder.copyBufferToBuffer(record(encoder), 0, read, 0, size);
    device.queue.submit([encoder.finish()]);
    const errors = Promise.all([device.popErrorScope(), device.popErrorScope()]);
    try {
      await read.mapAsync(GPUMapMode.READ);
      const error = (await errors).find(Boolean);
      if (error) throw new Error(error.message);
      return new Float32Array(read.getMappedRange().slice(0));
    } finally {
      read.destroy();
    }
  }

  return {
    start,
    ready: () => Boolean(gpu && gpu.ok),
    // Whether the filtered cells of `prep` are still on the GPU for peak().
    holds: (prep) => Boolean(gpu && gpu.ok && gpu.last && gpu.last.prep === prep),

    // DF average (dB per bin) over the process grid.
    async calibrate(prep, session, elevs, room) {
      const step = elevs.length === 25 ? 1 : 3;
      if (elevs.some((e, i) => e !== -60 + 5 * step * i)) throw new Error("unexpected elevation grid");
      const { lf, grid } = prep;
      const roomPromise = roomData(session, room, lf);
      roomPromise.catch(() => {});
      const { device } = gpu;
      if (!gpu.grid) gpu.grid = device.createBuffer({ size: grid._flat.byteLength, usage: GPUBufferUsage.STORAGE | GPUBufferUsage.COPY_DST });
      device.queue.writeBuffer(gpu.grid, 0, grid._flat);
      const model = filterModel(lf.subActive ? lf.hpSos : null, lf.fbFiltering);
      const [apply, spectrum, average] = await pipelines(model.nb);
      const rooms = await roomPromise;
      const nCells = elevs.length * NAZ * 2;
      const uniform = new ArrayBuffer(16);
      new Float32Array(uniform)[0] = lf.invAvgB;
      new Uint32Array(uniform).set([elevs.length, step, rooms.n ? 1 : 0], 1);
      const scratch = (size) => device.createBuffer({ size, usage: GPUBufferUsage.STORAGE | GPUBufferUsage.COPY_SRC });
      const bU = upload(uniform, GPUBufferUsage.UNIFORM), bRoom = upload(rooms.spectra), bGroup = upload(rooms.groupOfAz);
      const bY = scratch(nCells * (NS + model.nb) * 4), bSums = scratch(elevs.length * H * 4), bAvg = scratch(H * 4);
      try {
        const avg = await submit(H * 4, (enc) => {
          encode(enc, apply, [bU, gpu.grid, model.map, bY], Math.ceil((NS + model.nb) / 64), nCells);
          encode(enc, spectrum, [bU, bY, gpu.twiddles, model.spectra, bRoom, bGroup, bSums], 129, elevs.length);
          encode(enc, average, [bU, bSums, bAvg], Math.ceil(H / 64));
          return bAvg;
        });
        if (!avg.every(Number.isFinite)) throw new Error("non-finite calibration result");
        if (gpu.last) gpu.last.cells.destroy();
        gpu.last = { prep, cells: bY, model, elevs, rooms };
        return Float64Array.from(avg);
      } catch (err) {
        bY.destroy();
        throw err;
      } finally {
        for (const b of [bU, bRoom, bGroup, bSums, bAvg]) b.destroy();
      }
    },

    // Peak of |cell * eq + room * eq| over the post grid and samples < crop,
    // or null if samples >= 1024 cannot be ruled out.
    async peak(prep, postGrid, eqFilter, crop, legacyBiquads) {
      const { cells, model, elevs, rooms } = gpu.last;
      let eq = eqFilter;
      if (legacyBiquads.length) {
        eq = new Float64Array(eqFilter.length + 16384);
        eq.set(eqFilter);
        for (const s of legacyBiquads) {
          let z1 = 0, z2 = 0;
          for (let i = 0; i < eq.length; i++) {
            const x = eq[i], y = s.b0 * x + z1;
            z1 = s.b1 * x - s.a1 * y + z2;
            z2 = s.b2 * x - s.a2 * y;
            eq[i] = y;
          }
        }
      }
      const norm = (from, to = eq.length) => {
        let s = 0;
        for (let i = from; i < Math.min(to, eq.length); i++) s += eq[i] * eq[i];
        return Math.sqrt(s);
      };
      const eqHead = new Float32Array(NH);
      eqHead.set(eq.subarray(0, NH));
      const n0 = norm(0, NS), n1 = norm(NS), nAll = Math.hypot(n0, n1), nFar = norm(NH - NS + 1);

      // Per room channel: exact early part, and a bound on everything later
      // from its strongest 256-sample and EQ-length windows.
      const nCh = rooms.n * 2;
      const roomHead = new Float32Array(Math.max(1, nCh) * NH), roomLate = new Float64Array(nCh);
      for (let c = 0; c < nCh; c++) {
        const at = (c >> 1) * ROOM_EXTRA + (c & 1) * (NH + BLOCKS);
        roomHead.set(convolveF32MainWasm(rooms.extra.subarray(at, at + NH), eqHead, NH), c * NH);
        const blocks = rooms.extra.subarray(at + NH, at + NH + BLOCKS);
        const span = Math.ceil(eq.length / 256) + 1;
        let near = 0, long = 0, run = 0;
        for (let i = (NH - NS) / 256; i < BLOCKS - 1; i++) near = Math.max(near, blocks[i] + blocks[i + 1]);
        for (let i = 0; i < BLOCKS; i++) {
          run += blocks[i] - (i >= span ? blocks[i - span] : 0);
          long = Math.max(long, run);
        }
        roomLate[c] = (n0 * Math.sqrt(near) + n1 * Math.sqrt(long)) * 1.001;
      }

      const items = [];
      for (const elev of postGrid.elevs) {
        const ei = elevs.indexOf(elev);
        if (ei < 0) return null;
        for (const azDeg of postGrid.azims) {
          const az = Math.trunc(azDeg / 5);
          for (let ear = 0; ear < 2; ear++) items.push((ei * NAZ + az) * 2 + ear, rooms.groupOfAz[az] * 2 + ear);
        }
      }
      const n = items.length / 2;
      const pipeline = (await pipelines(model.nb))[3];
      const bU = upload(Uint32Array.of(Math.min(NH, crop), rooms.n ? 1 : 0, 0, 0), GPUBufferUsage.UNIFORM);
      const bEq = upload(eqHead), bRoom = upload(roomHead), bItems = upload(Uint32Array.from(items));
      const bOut = gpu.device.createBuffer({ size: n * 16, usage: GPUBufferUsage.STORAGE | GPUBufferUsage.COPY_SRC });
      try {
        const res = await submit(n * 16, (enc) => {
          encode(enc, pipeline, [bU, cells, model.tails, bEq, bRoom, bItems, bOut], n);
          return bOut;
        });
        let peak = 0, late = 0;
        for (let i = 0; i < n; i++) {
          peak = Math.max(peak, res[i * 4]);
          if (crop <= NH) continue;
          const head = Math.sqrt(res[i * 4 + 1]), tail = Math.sqrt(res[i * 4 + 2]) + res[i * 4 + 3];
          late = Math.max(late, (head * nFar + tail * nAll) * 1.001 + (rooms.n ? roomLate[items[i * 2 + 1]] : 0));
        }
        return peak > 0 && late < peak ? peak : null;
      } finally {
        for (const b of [bU, bEq, bRoom, bItems, bOut]) b.destroy();
      }
    }
  };
})();
// Device setup and shader compilation take ~0.5 s.
if (typeof requestIdleCallback === "function") requestIdleCallback(() => ashWebGpu.start(), { timeout: 4000 });
else setTimeout(() => ashWebGpu.start(), 1500);
