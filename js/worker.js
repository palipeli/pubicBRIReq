// Boot of all workers; what they do is Rust (native/). The page names each one:
// "ash" (BRIR generation), "recorder" (only while recording) or "spatial" (only
// while a track plays or files are imported).
const v = new URLSearchParams(self.location.search).get("v");
const q = v ? `?v=${v}` : "";
const early = []; // messages that arrive before Rust takes over
self.onmessage = (e) => early.push(e.data);

const load = (dir, file, global) => {
  importScripts(`../vendor/${dir}/${file}.js${q}`);
  const wasm = self.eval(global);
  return wasm({ module_or_path: `../vendor/${dir}/${file}_bg.wasm${q}` }).then(() => wasm);
};
const fail = (extra) => (err) => self.postMessage({ ...extra, error: String((err && err.message) || err) });

if (self.name === "ash") {
  load("ash-host", "ash_host", "ashHost")
    .then((ash) => ash.workerStart(early, `../vendor/ash-core/ash-core-simd.wasm${q}`))
    .catch((err) => setTimeout(() => { throw err; })); // reaches the page's onerror
} else if (self.name === "recorder") {
  load("recorder", "recorder", "recorder").then((recorder) => {
    self.onmessage = (e) => recorder.start(e.data);
    early.forEach((m) => recorder.start(m));
  }).catch(fail({ done: true }));
} else {
  load("spatial", "spatial", "spatial").then((spatial) => {
    const run = (m) => Promise.resolve().then(() => spatial.message(m)).catch(fail({}));
    self.onmessage = (e) => run(e.data);
    early.forEach(run);
  }).catch(fail({}));
}
