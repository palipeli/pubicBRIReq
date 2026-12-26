// ASH worker boot. The task loop is Rust (native/ash-host/src/worker.rs).
const v = new URLSearchParams(self.location.search).get("v");
const q = v ? `?v=${v}` : "";
const queued = []; // messages that arrive before Rust takes over
self.onmessage = (e) => queued.push(e.data);
importScripts(`../vendor/ash-host/ash_host.js${q}`);
ashHost({ module_or_path: `../vendor/ash-host/ash_host_bg.wasm${q}` })
  .then(() => ashHost.workerStart(queued, `../vendor/ash-core/ash-core-simd.wasm${q}`))
  .catch((err) => setTimeout(() => { throw err; })); // reaches the page's onerror
