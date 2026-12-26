// Recorder worker boot; exists only while recording. The work is Rust
// (native/recorder/src/web.rs).
const v = new URLSearchParams(self.location.search).get("v");
const q = v ? `?v=${v}` : "";
self.onmessage = (e) => {
  importScripts(`../vendor/recorder/recorder.js${q}`);
  recorder({ module_or_path: `../vendor/recorder/recorder_bg.wasm${q}` })
    .then(() => recorder.start(e.data))
    .catch((err) => self.postMessage({ done: true, error: String((err && err.message) || err) }));
};
