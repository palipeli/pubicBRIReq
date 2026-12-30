// All AudioWorklet processors. Classes with registerProcessor have to be JS; the
// sound is made by the WASM cores (native/briq, native/briq-surround).

// --- briq: the effects chain with the BRIR ---
//   init  {wasmBytes, program, ir, hostBlock}  -> ready {latencySamples} | initError
//   patch {op, values, reqId} -> patched {reqId, status};  reset;  close
// The program is compiled on the page (native/briq/src/compiler.rs); the impulse
// response is channel after channel at the context's rate.
//
// Engines of closed nodes, for the next node. Each new BRIR gets a new node, and
// Chrome runs out of address space for WASM memories after about 100 if closed
// nodes keep theirs until garbage collection. WASM memory cannot shrink and leaves
// holes when it grows: an engine is empty while idle, is reused only for an impulse
// response of about the same length, and goes after IDLE_SECONDS.
const idleCores = []; // {core, samples}
const surroundIdle = []; // {core, partition}
const compiledMods = new Map(); // fingerprint -> Promise<WebAssembly.Module>
const IDLE_SECONDS = 2;
const IDLE_MOST = 2; // discard excess engines immediately
let idleSince = 0;
let collections = 0; // still to ask for

function getModule(bytes) {
  const isView = ArrayBuffer.isView(bytes);
  const buf = isView ? bytes.buffer : bytes;
  const off = isView ? bytes.byteOffset : 0;
  const len = bytes.byteLength;
  const dv = new DataView(buf, off, len);
  const first = len >= 4 ? dv.getUint32(0, true) : 0;
  const last = len >= 8 ? dv.getUint32(len - 4, true) : 0;
  const key = `${len}:${first}:${last}`;
  let pending = compiledMods.get(key);
  if (!pending) {
    if (compiledMods.size >= 4) compiledMods.clear();
    pending = WebAssembly.compile(bytes).catch((err) => {
      compiledMods.delete(key);
      throw err;
    });
    compiledMods.set(key, pending);
  }
  return pending;
}

function keepCore(core, samples) {
  core.load_program(0); // frees the chain
  if (idleCores.length >= IDLE_MOST) {
    idleCores.shift();
    collections = Math.max(collections, 2);
  }
  idleCores.push({ core, samples });
  idleSince = currentTime;
}

function takeCore(samples) {
  let i = idleCores.findIndex((e) => samples <= e.samples && e.samples <= 1.25 * samples);
  if (i < 0 && idleCores.length >= IDLE_MOST) i = 0;
  return i < 0 ? null : idleCores.splice(i, 1)[0].core;
}

function keepSurround(core, partition) {
  try { core.reset(); } catch (_) {}
  if (surroundIdle.length >= IDLE_MOST) {
    surroundIdle.shift();
    collections = Math.max(collections, 2);
  }
  surroundIdle.push({ core, partition });
  idleSince = currentTime;
}

function takeSurround(partition) {
  const i = surroundIdle.findIndex((e) => e.partition === partition);
  return i < 0 ? null : surroundIdle.splice(i, 1)[0].core;
}

function dropIdleCores() {
  if (idleCores.length || surroundIdle.length) collections = 3;
  idleCores.length = 0;
  surroundIdle.length = 0;
  // Never touched, so it costs nothing, but its size makes Chrome collect the engines:
  // the first only starts a collection, the next ones, a second apart, end it.
  new ArrayBuffer(96 * 1024 * 1024);
  collections--;
  if (collections <= 0) compiledMods.clear();
  idleSince = currentTime - IDLE_SECONDS + 1;
}

class BriqProcessor extends AudioWorkletProcessor {
  constructor() {
    super();
    this.ready = false;
    this.closed = false;
    this.offline = false;
    this.offlineFrames = 0;
    this.renderedFrames = 0;
    this.core = null;
    this.inPtr = 0;
    this.outPtr = 0;
    this.mem = null;
    this.outViews = null;
    this.outViewLen = 0;
    this.stride = 128;
    this.port.onmessage = (e) => this.handleMessage(e.data);
  }

  releaseOffline() {
    if (this.core) try { this.core.load_program(0); } catch (_) {}
    this.closed = true;
    this.core = this.mem = this.outViews = null;
    this.ready = false;
    this.port.onmessage = null;
  }

  handleMessage(msg) {
    if (!msg || typeof msg.type !== "string") return;
    if (msg.type === "init") { this.init(msg); return; }
    if (msg.type === "close") {
      if (this.offline) { this.releaseOffline(); return; }
      if (this.core) keepCore(this.core, this.irSamples);
      this.closed = true;
      this.core = this.mem = this.outViews = null; // a view keeps the engine's whole memory
      this.ready = false;
      this.port.onmessage = null;
      return;
    }
    if (!this.ready || !this.core) return;
    try {
      if (msg.type === "patch") {
        const values = msg.values;
        if (!values || !values.length) return;
        const ptr = this.core.patch_ptr();
        new Float64Array(this.core.memory.buffer, ptr, values.length).set(values);
        const status = this.core.patch_params(msg.op >>> 0, 0, ptr, values.length);
        if (msg.reqId) this.port.postMessage({ type: "patched", reqId: msg.reqId, status });
      } else if (msg.type === "reset") {
        this.core.reset();
      }
    } catch (_) {}
  }

  // Cached output views over the core's staging, sized to the host chunk
  // length (created lazily in process()). Recreated only when the chunk
  // size changes or the wasm memory buffer is replaced/grown; using them
  // avoids a subarray() TypedArray allocation per quantum per channel.
  cacheMemViews() {
    this.mem = new Float32Array(this.core.memory.buffer);
    this.outViews = null;
    this.outViewLen = 0;
  }

  async init(msg) {
    try {
      if (!msg.wasmBytes) throw new Error("briq wasm bytes missing");
      if (!msg.program || !msg.program.length) throw new Error("briq program missing");
      this.offline = !msg.hostBlock;
      this.offlineFrames = msg.offlineFrames || 0;
      this.renderedFrames = 0;
      this.irSamples = msg.ir ? msg.ir.length : 0;
      const ex = (this.offline ? null : takeCore(this.irSamples)) || (await WebAssembly.instantiate(await getModule(msg.wasmBytes), {})).exports;
      if (typeof ex.abi_version !== "function" || ex.abi_version() !== 1) {
        throw new Error("briq ABI version mismatch (want 1)");
      }
      if (this.closed) {
        if (this.offline) { try { ex.load_program(0); } catch (_) {} } else keepCore(ex, this.irSamples);
        return;
      }
      this.core = ex;
      if (typeof ex.set_relaxed_simd === "function") ex.set_relaxed_simd(msg.relaxedSimd ? 1 : 0);
      ex.set_host_block(msg.hostBlock); // engines are reused: set it even when 0
      this.inPtr = ex.staging_in_ptr();
      this.outPtr = ex.staging_out_ptr();
      this.stride = (typeof ex.max_frames === "function" && ex.max_frames()) || 128;
      if (msg.ir && msg.ir.length) {
        const ptr = ex.ir_reserve(msg.ir.length);
        if (!ptr) throw new Error("briq IR staging allocation failed");
        const dst = new Float32Array(ex.memory.buffer, ptr, msg.ir.length);
        dst.set(msg.ir);
      }
      new Uint8Array(ex.memory.buffer).set(msg.program, ex.program_ptr());
      const status = ex.load_program(msg.program.length);
      if (status !== 0) throw new Error(`briq load_program failed (${status})`);
      this.cacheMemViews();
      this.ready = true;
      this.port.postMessage({ type: "ready", latencySamples: ex.latency_samples() });
    } catch (err) {
      this.core = null;
      this.port.postMessage({ type: "initError", message: String((err && err.message) || err) });
    }
  }

  process(inputs, outputs) {
    if (this.closed) return false;
    if ((idleCores.length || surroundIdle.length || collections) && currentTime - idleSince > IDLE_SECONDS) dropIdleCores();
    const input = inputs[0] || [];
    const output = outputs[0] || [];
    if (!this.ready || !this.core) {
      for (let c = 0; c < output.length; c++) {
        if (input[c]) output[c].set(input[c]);
        else output[c].fill(0);
      }
      return true;
    }
    try {
      const frames = output[0] ? output[0].length : 0;
      // Views are cached; refresh only if the wasm heap was replaced/grown
      // (no allocation happens after load, so this is a rare branch).
      if (!this.mem || this.mem.buffer !== this.core.memory.buffer) {
        this.cacheMemViews();
      }
      const mem = this.mem;
      const stride = this.stride;
      // Hosts may render any quantum size; the core processes up to
      // `stride` frames per call and keeps state across calls, so the
      // common case (quantum <= stride) is a single core call.
      for (let off = 0; off < frames; off += stride) {
        const n = Math.min(stride, frames - off);
        for (let c = 0; c < 2; c++) {
          const base = (this.inPtr >> 2) + c * stride;
          const src = input[c];
          // Full-quantum fast case: copy the host array directly — no
          // subarray view allocation per quantum on the realtime thread.
          if (src && off === 0 && n === src.length) mem.set(src, base);
          else if (src) { for (let i = 0; i < n; i++) mem[base + i] = src[off + i]; }
          else mem.fill(0, base, base + n);
          // No zero-fill past n: the core copies only live frames.
        }
        // In-place staging: process() runs directly in this.inPtr (zero internal copies).
        this.core.process(this.inPtr, this.inPtr, n);
        if (!this.outViews || this.outViewLen !== n) {
          this.outViews = [
            new Float32Array(mem.buffer, this.inPtr, n),
            new Float32Array(mem.buffer, this.inPtr + stride * 4, n)
          ];
          this.outViewLen = n;
        }
        for (let c = 0; c < output.length; c++) {
          if (c < 2 && this.outViews) output[c].set(this.outViews[c], off);
          else {
            const base = (this.inPtr >> 2) + c * stride;
            output[c].set(mem.subarray(base, base + n), off);
          }
        }
      }
      if (this.offline && this.offlineFrames > 0) {
        this.renderedFrames += frames;
        if (this.renderedFrames >= this.offlineFrames) {
          this.releaseOffline();
          return false;
        }
      }
    } catch (_) {
      for (const channel of output) channel.fill(0);
    }
    return true;
  }
}

registerProcessor("briq-processor", BriqProcessor);

// --- briq-surround: eight inputs folded to two ears ---
//   init {wasmBytes} -> ready | initError;  uploadIRs {16 * taps floats};
//   setParams {128 floats, the taps in them before loadIR};  loadIR -> irLoaded
class Upmix71Processor extends AudioWorkletProcessor {
  constructor() {
    super();
    this.ready = false;
    this.closed = false;
    this.core = null;
    this.mem32 = null;
    this.outViews = null;
    this.outViewLen = 0;
    this.stagePtr = 0;
    this.zeroMask = 0;
    this.zeroLen = 0;
    this.pending = [];
    this.port.onmessage = (e) => this.handleMessage(e.data);
  }

  handleMessage(msg) {
    if (!msg || typeof msg.type !== "string") return;
    if (msg.type === "init") { this.init(msg); return; }
    if (msg.type === "close") {
      if (this.core) keepSurround(this.core, this.partitionSize);
      this.closed = true;
      this.core = this.mem32 = this.outViews = null;
      this.outViewLen = 0;
      this.pending.length = 0;
      this.ready = false;
      this.port.onmessage = null;
      return;
    }
    if (msg.type === "uploadIRs" || msg.type === "setParams" || msg.type === "loadIR" || msg.type === "reset") {
      if (this.ready && this.core) this.applyOne(msg);
      else this.pending.push(msg);
    }
  }

  cacheViews() {
    this.mem32 = new Float32Array(this.core.memory.buffer);
    this.outViews = null;
    this.outViewLen = 0;
    this.zeroMask = 0;
    this.zeroLen = 0;
  }

  async init(msg) {
    try {
      if (!msg.wasmBytes) throw new Error("wasm bytes missing");
      const wantPart = msg.large ? 512 : 128;
      const ex = takeSurround(wantPart) || (await WebAssembly.instantiate(await getModule(msg.wasmBytes), {})).exports;
      if (ex.abi_version() !== 5) throw new Error("briq-surround ABI version mismatch (want 5)");
      const part = ex.partition_size ? ex.partition_size() : 128;
      if (this.closed) { keepSurround(ex, part); return; }
      this.core = ex;
      this.stagePtr = ex.staging_ptr();
      this.paramWords = ex.params_ptr() / 4;
      this.stageWords = this.stagePtr / 4;
      this.maxFrames = ex.max_frames();
      this.partitionSize = part;
      this.cacheViews();
      ex.init(sampleRate);
      this.ready = true;
      this.port.postMessage({ type: "ready", abi: 5, partition: this.partitionSize });
    } catch (err) {
      this.port.postMessage({ type: "initError", message: String(err && err.message || err) });
    }
  }

  applyOne(msg) {
    // ir_reserve can grow WASM memory (detaching the old buffer): refresh
    // the view before every message so following writes land correctly.
    if (!this.mem32 || this.mem32.buffer !== this.core.memory.buffer) this.cacheViews();
    const mem = this.mem32;
    try {
      if (msg.type === "uploadIRs") {
        if (msg.data && msg.data.length && this.core.ir_reserve) {
          const ptr = this.core.ir_reserve(msg.data.length);
          if (!ptr) throw new Error("briq-surround ir_reserve failed");
          new Float32Array(this.core.memory.buffer, ptr, msg.data.length).set(msg.data);
          this.cacheViews();
        }
      } else if (msg.type === "setParams") {
        if (msg.data && msg.data.length === 128) mem.set(msg.data, this.paramWords);
      } else if (msg.type === "loadIR") {
        this.core.load_ir();
        this.port.postMessage({ type: "irLoaded" });
      } else if (msg.type === "reset") {
        this.core.reset();
      }
    } catch (_) {}
  }

  applyPending() {
    if (!this.core || !this.pending.length) return;
    const queued = this.pending.splice(0);
    for (const msg of queued) this.applyOne(msg);
  }

  passthrough(inputs, outputs) {
    const input = inputs[0] || [];
    const output = outputs[0] || [];
    for (let c = 0; c < output.length; c++) {
      if (input[c]) output[c].set(input[c]);
      else output[c].fill(0);
    }
  }

  process(inputs, outputs) {
    if (this.closed) return false;
    if ((idleCores.length || surroundIdle.length || collections) && currentTime - idleSince > IDLE_SECONDS) dropIdleCores();
    const output = outputs[0] || [];
    if (!this.ready || !this.core) {
      this.passthrough(inputs, outputs);
      return true;
    }
    this.applyPending();
    try {
      if (!this.mem32 || this.mem32.buffer !== this.core.memory.buffer) {
        this.cacheViews();
      }
      const input = inputs[0] || [];
      const frames = output[0] ? output[0].length : 0;
      const n = Math.min(frames, this.maxFrames);
      const mem = this.mem32, st = this.stageWords, mf = this.maxFrames;
      if (this.zeroLen !== n) {
        this.zeroMask = 0;
        this.zeroLen = n;
      }
      // Staging: 8 input slots (0..7), then outL (8), outR (9).
      for (let c = 0; c < 8; c++) {
        const src = input[c];
        const base = st + c * mf;
        const bit = 1 << c;
        if (!src) {
          if ((this.zeroMask & bit) === 0) {
            mem.fill(0, base, base + n);
            this.zeroMask |= bit;
          }
        } else {
          this.zeroMask &= ~bit;
          // Full-buffer fast case: no subarray view allocation in process().
          if (src.length === n) mem.set(src, base);
          else { for (let i = 0; i < n; i++) mem[base + i] = src[i]; }
        }
      }
      const base = this.stagePtr;
      this.core.process(base, base + 8 * mf * 4, base + 9 * mf * 4, n);
      if (!this.outViews || this.outViewLen !== n) {
        this.outViews = [
          new Float32Array(mem.buffer, base + 8 * mf * 4, n),
          new Float32Array(mem.buffer, base + 9 * mf * 4, n)
        ];
        this.outViewLen = n;
      }
      if (output[0]) output[0].set(this.outViews[0]);
      if (output[1]) output[1].set(this.outViews[1]);
      if (frames > n && output[0]) {
        output[0].fill(0, n);
        if (output[1]) output[1].fill(0, n);
      }
    } catch (err) {
      for (const ch of output) ch.fill(0);
      this.port.postMessage({ type: "processingError", message: String(err && err.message || err) });
      return false;
    }
    return true;
  }
}

registerProcessor("briq-surround-processor", Upmix71Processor);

// --- Recorder, for browsers without MediaStreamTrackProcessor ---
// Blocks of input samples to the recorder's worker, then null.
const FRAMES = 4096;

registerProcessor("recorder-capture", class extends AudioWorkletProcessor {
  constructor() {
    super();
    this.started = false;
    this.stopping = false;
    this.done = false;
    this.port.onmessage = ({ data }) => {
      if (data) { this.out = data; return; }
      if (this.started) { this.stopping = true; return; }
      this.finish();
    };
  }
  finish() {
    this.flush();
    if (this.out) this.out.postMessage(null);
    this.out = this.block = this.port.onmessage = null;
    this.done = true;
  }
  flush() {
    if (!this.block || !this.at) return;
    const planes = this.block.map((p) => (this.at < FRAMES ? p.slice(0, this.at) : p));
    this.out.postMessage(planes, planes.map((p) => p.buffer));
    this.block = null;
  }
  process([input]) {
    this.started = true;
    if (this.done) return false;
    if (this.stopping) { this.finish(); return false; }
    if (!this.out || !input.length) return true;
    if (!this.block) {
      this.block = input.map(() => new Float32Array(FRAMES));
      this.at = 0;
    }
    const n = input[0].length;
    this.block.forEach((p, c) => p.set(input[Math.min(c, input.length - 1)], this.at));
    this.at += n;
    if (this.at + n > FRAMES) this.flush();
    return true;
  }
});

// --- Spatial player ---
// Plays the blocks of its worker: planar stereo, handed back over the same port once
// heard. `null` there drops what is queued. The page sends {port} once, then {play}
// and {end}. Everything fades in 12 ms.
registerProcessor("spatial-out", class extends AudioWorkletProcessor {
  constructor() {
    super();
    this.queue = [];
    this.at = this.drop = this.gain = 0;
    this.port.onmessage = ({ data }) => {
      if (data.end) {
        this.over = true;
        if (!this.gain && !this.play) this.cleanup();
      }
      if ("play" in data) this.play = data.play;
      if (!data.port) return;
      this.worker = data.port;
      this.worker.onmessage = (e) => {
        if (e.data) this.queue.push(e.data);
        else this.drop = this.queue.length;
      };
    };
  }
  cleanup() {
    this.queue.length = 0;
    this.port.onmessage = null;
    if (this.worker) {
      this.worker.onmessage = null;
      this.worker = null;
    }
  }
  done() {
    const block = this.queue.shift();
    if (this.worker) this.worker.postMessage(block, [block.buffer]);
    this.at = 0;
  }
  process(_, [[left, right]]) {
    const step = 1 / (0.012 * sampleRate);
    if (!this.gain) while (this.drop) { this.drop--; this.done(); }
    const target = this.play && !this.drop ? 1 : 0;
    if (!this.gain && !target) {
      if (this.over) { this.cleanup(); return false; }
      return true;
    }
    if (!this.queue.length) {
      if (this.gain) this.port.postMessage("empty");
      this.gain = 0;
      if (this.over) { this.cleanup(); return false; }
      return true;
    }
    const len = left.length;
    if (this.gain === 1 && target === 1 && !this.drop) {
      // Steady-state playback fast path: bulk copy with no per-sample fade math.
      let off = 0;
      while (off < len && this.queue.length) {
        const block = this.queue[0], half = block.length >> 1;
        const take = Math.min(len - off, half - this.at);
        const at = this.at;
        if (right) {
          for (let i = 0; i < take; i++) {
            left[off + i] = block[at + i];
            right[off + i] = block[half + at + i];
          }
        } else {
          for (let i = 0; i < take; i++) left[off + i] = block[at + i];
        }
        off += take;
        this.at = at + take;
        if (this.at === half) this.done();
      }
      if (this.over) { this.cleanup(); return false; }
      return true;
    }
    for (let i = 0; i < len && this.queue.length; i++) {
      const block = this.queue[0], half = block.length >> 1;
      this.gain = target ? Math.min(1, this.gain + step) : Math.max(0, this.gain - step);
      left[i] = block[this.at] * this.gain;
      if (right) right[i] = block[half + this.at] * this.gain;
      if (++this.at === half) { if (this.drop) this.drop--; this.done(); }
    }
    if (this.over) { this.cleanup(); return false; }
    return true;
  }
});
