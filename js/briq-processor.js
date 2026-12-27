/**
 * ============================================================================
 * 27b. briq WORKLET PROCESSOR (not a page <script>)
 * ============================================================================
 * Hosts the briq DSP core (native/briq, vendor/briq/*.wasm) inside a single
 * AudioWorklet node. Protocol from js/briq-worklet.js:
 *   init  {wasmBytes, program, ir, hostBlock}  -> ready {latencySamples} | initError
 *   patch {op, values: Float64Array}
 *   reset {}
 *   close {}
 * The program (ops + f64 params) is compiled on the main thread by
 * compileBriqProgramRust (native/briq/src/compiler.rs); the IR is
 * channel-major f32 already prepared at the
 * context sample rate.
 * ============================================================================
 */
// Engines of closed nodes, for the next node. Each new BRIR gets a new node, and
// Chrome runs out of address space for WASM memories after about 100 if closed
// nodes keep theirs until garbage collection.
const idleCores = [];

class BriqProcessor extends AudioWorkletProcessor {
  constructor() {
    super();
    this.ready = false;
    this.closed = false;
    this.core = null;
    this.inPtr = 0;
    this.outPtr = 0;
    this.mem = null;
    this.outViews = null;
    this.outViewLen = 0;
    this.stride = 128;
    this.port.onmessage = (e) => this.handleMessage(e.data);
  }

  handleMessage(msg) {
    if (!msg || typeof msg.type !== "string") return;
    if (msg.type === "init") { this.init(msg); return; }
    if (msg.type === "close") {
      if (this.core) idleCores.push(this.core);
      this.closed = true;
      this.core = this.mem = null;
      this.ready = false;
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
      const ex = idleCores.pop() || (await WebAssembly.instantiate(msg.wasmBytes, {})).instance.exports;
      if (typeof ex.abi_version !== "function" || ex.abi_version() !== 1) {
        throw new Error("briq ABI version mismatch (want 1)");
      }
      if (this.closed) { idleCores.push(ex); return; }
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
        this.core.process(this.inPtr, this.outPtr, n);
        if (!this.outViews || this.outViewLen !== n) {
          this.outViews = [
            new Float32Array(mem.buffer, this.outPtr, n),
            new Float32Array(mem.buffer, this.outPtr + stride * 4, n)
          ];
          this.outViewLen = n;
        }
        for (let c = 0; c < output.length; c++) {
          if (c < 2 && this.outViews) output[c].set(this.outViews[c], off);
          else {
            const base = (this.outPtr >> 2) + c * stride;
            output[c].set(mem.subarray(base, base + n), off);
          }
        }
      }
    } catch (_) {
      for (const channel of output) channel.fill(0);
    }
    return true;
  }
}

registerProcessor("briq-processor", BriqProcessor);
