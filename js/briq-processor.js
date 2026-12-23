/**
 * ============================================================================
 * 27b. briq WORKLET PROCESSOR (not a page <script>)
 * ============================================================================
 * Hosts the briq DSP core (native/briq, vendor/briq/*.wasm) inside a single
 * AudioWorklet node. Protocol from js/briq-worklet.js:
 *   init  {wasmBytes, program, ir}  -> ready {latencySamples} | initError
 *   patch {op, values: Float64Array}
 *   reset {}
 *   close {}
 * The program (ops + f64 params) is compiled on the main thread by
 * js/briq-program.js; the IR is channel-major f32 already prepared at the
 * context sample rate.
 * ============================================================================
 */
class BriqProcessor extends AudioWorkletProcessor {
  constructor() {
    super();
    this.ready = false;
    this.closed = false;
    this.core = null;
    this.inPtr = 0;
    this.outPtr = 0;
    this.port.onmessage = (e) => this.handleMessage(e.data);
  }

  handleMessage(msg) {
    if (!msg || typeof msg.type !== "string") return;
    if (msg.type === "init") { this.init(msg); return; }
    if (msg.type === "close") { this.closed = true; this.core = null; this.ready = false; return; }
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

  async init(msg) {
    try {
      if (!msg.wasmBytes) throw new Error("briq wasm bytes missing");
      if (!msg.program || !msg.program.length) throw new Error("briq program missing");
      const { instance } = await WebAssembly.instantiate(msg.wasmBytes, {});
      const ex = instance.exports;
      if (typeof ex.abi_version !== "function" || ex.abi_version() !== 1) {
        throw new Error("briq ABI version mismatch (want 1)");
      }
      this.core = ex;
      this.inPtr = ex.staging_in_ptr();
      this.outPtr = ex.staging_out_ptr();
      if (msg.ir && msg.ir.length) {
        const ptr = ex.ir_reserve(msg.ir.length);
        if (!ptr) throw new Error("briq IR staging allocation failed");
        const dst = new Float32Array(ex.memory.buffer, ptr, msg.ir.length);
        dst.set(msg.ir);
      }
      new Uint8Array(ex.memory.buffer).set(msg.program, ex.program_ptr());
      const status = ex.load_program(msg.program.length);
      if (status !== 0) throw new Error(`briq load_program failed (${status})`);
      this.mem = new Float32Array(ex.memory.buffer);
      // Cached 128-frame staging views (refreshed only if the heap grows).
      this.slotL = this.mem.subarray(this.inPtr >> 2, (this.inPtr >> 2) + 128);
      this.slotR = this.mem.subarray((this.inPtr >> 2) + 128, (this.inPtr >> 2) + 256);
      this.ready = true;
      this.port.postMessage({ type: "ready", latencySamples: ex.latency_samples() });
    } catch (err) {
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
      if (this.mem.buffer !== this.core.memory.buffer) {
        this.mem = new Float32Array(this.core.memory.buffer);
        this.slotL = this.mem.subarray(this.inPtr >> 2, (this.inPtr >> 2) + 128);
        this.slotR = this.mem.subarray((this.inPtr >> 2) + 128, (this.inPtr >> 2) + 256);
      }
      const mem = this.mem;
      const inBase = this.inPtr >> 2;
      // Hosts may render any quantum size (Chrome uses 128..512 frames
      // depending on rate/latencyHint); the core processes up to 128 frames
      // per call and keeps state across calls.
      for (let off = 0; off < frames; off += 128) {
        const n = Math.min(128, frames - off);
        for (let c = 0; c < 2; c++) {
          const base = inBase + c * 128;
          const src = input[c];
          if (src) {
            // Common 128-frame quantum: copy the whole channel with no
            // per-block subarray allocation.
            if (off === 0 && src.length === n) mem.set(src, base);
            else mem.set(src.subarray(off, off + n), base);
          } else {
            mem.fill(0, base, base + n);
          }
          if (n < 128) mem.fill(0, base + n, base + 128);
        }
        // In-place: the core may reuse the input staging for output, so no
        // second WASM staging buffer is read back.
        this.core.process(this.inPtr, this.inPtr, n);
        for (let c = 0; c < output.length; c++) {
          const slot = c === 0 ? this.slotL : c === 1 ? this.slotR : null;
          if (!slot) continue;
          output[c].set(n === 128 ? slot : slot.subarray(0, n), off);
        }
      }
    } catch (_) {
      for (const channel of output) channel.fill(0);
    }
    return true;
  }
}

registerProcessor("briq-processor", BriqProcessor);
