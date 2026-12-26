// Recorder capture for browsers without MediaStreamTrackProcessor: blocks of
// input samples to the recorder worker, then null.
const FRAMES = 4096;

registerProcessor("recorder-capture", class extends AudioWorkletProcessor {
  constructor() {
    super();
    this.port.onmessage = ({ data }) => {
      if (data) { this.out = data; return; }
      this.flush();
      this.out.postMessage(null);
      this.done = true;
    };
  }
  flush() {
    if (!this.block || !this.at) return;
    const planes = this.block.map((p) => (this.at < FRAMES ? p.slice(0, this.at) : p));
    this.out.postMessage(planes, planes.map((p) => p.buffer));
    this.block = null;
  }
  process([input]) {
    if (this.done) return false;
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
