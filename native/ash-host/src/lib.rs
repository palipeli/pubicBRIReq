//! ASH BRIR generation host: the orchestration of the ash-core engine (grid,
//! room, calibration, EQ design, export), its worker pool and shared-memory
//! jobs. The page (index.html) loads this as the `ashHost` global; workers load
//! it from js/ash-worker.js. Dataset loading and UI stay on the page, reached
//! through the hooks given to `configure`.

mod core;
mod gpu;
mod grid;
mod js;
mod pool;
mod room;
mod shared;
mod state;
mod synth;
mod worker;

use wasm_bindgen::prelude::*;

/// Set the worker script URL and the page hooks (`ensureSofaIr`,
/// `ensureRoomSectors`, `resample`, `fetchNpy`, `forgetNpy`, `warn`), and set
/// up WebGPU when the page is next idle.
#[wasm_bindgen]
pub fn configure(worker_url: String, hooks: &JsValue) -> Result<(), JsValue> {
    let hooks = state::Hooks::new(hooks)?;
    state::with(|h| {
        h.worker_url = worker_url;
        h.hooks = Some(hooks);
    });
    start_gpu_when_idle()
}

fn start_gpu_when_idle() -> Result<(), JsValue> {
    let global = js_sys::global();
    let start = Closure::once_into_js(gpu::start);
    if js::get(&global, "requestIdleCallback").is_function() {
        let options = js::object(&[("timeout", 4000.into())]);
        js::method(&global, "requestIdleCallback", &[start, options.into()])?;
    } else {
        js::method(&global, "setTimeout", &[start, 1500.into()])?;
    }
    Ok(())
}

/// Whether generations use WebGPU (for tests and benchmarks).
#[wasm_bindgen(js_name = gpuReady)]
pub fn gpu_ready() -> bool {
    gpu::ready()
}

/// The main-thread ash-core instance, and its compiled module for the workers.
#[wasm_bindgen(js_name = setCore)]
pub fn set_core(exports: JsValue, module: JsValue) -> Result<(), JsValue> {
    state::set_core(exports, module)
}

/// Whether the core should be instantiated with shared memory.
#[wasm_bindgen(js_name = canShare)]
pub fn can_share() -> bool {
    state::can_share()
}

/// The ash-core module with its memory declared shared.
#[wasm_bindgen(js_name = sharedMemoryModule)]
pub fn shared_memory_module(bytes: &[u8]) -> Result<Vec<u8>, JsValue> {
    shared::with_shared_memory(bytes).ok_or_else(|| js::error("ash-core has no memory section"))
}

#[wasm_bindgen]
pub async fn synthesize(job: JsValue) -> Result<JsValue, JsValue> {
    synth::synthesize(job).await
}

/// A copy of the HRIR grid [25][72][2][256] of a listener.
#[wasm_bindgen(js_name = gridFlat)]
pub async fn grid_flat(sofa: JsValue, opts: JsValue) -> Result<JsValue, JsValue> {
    synth::grid_flat(sofa, opts).await
}

/// BS.1770 integrated loudness, measured in a worker.
#[wasm_bindgen]
pub async fn lufs(channels: JsValue, fs: f64) -> Result<f64, JsValue> {
    pool::lufs(&channels, fs).await
}

#[wasm_bindgen]
pub fn prewarm() -> Result<(), JsValue> {
    pool::prewarm()
}

/// Copy freshly loaded datasets into the shared memory ahead of a generation.
#[wasm_bindgen(js_name = stageSources)]
pub fn stage_sources(room: &JsValue, sofa: &JsValue) -> Result<(), JsValue> {
    state::stage_sources(room, sofa)
}

/// Forget the last generation's results, so the next one rebuilds them.
#[wasm_bindgen(js_name = dropReuse)]
pub fn drop_reuse() {
    state::with(|h| h.drop_reuse());
}

/// Free what is only kept to make the next generation fast.
#[wasm_bindgen(js_name = releaseCaches)]
pub fn release_caches() {
    state::with(|h| h.release());
}

#[wasm_bindgen(js_name = terminateWorkers)]
pub fn terminate_workers() {
    pool::terminate_all();
}

/// Run the task loop of a worker (called by js/ash-worker.js).
#[wasm_bindgen(js_name = workerStart)]
pub fn worker_start(queued: js_sys::Array, core_url: String) {
    worker::start(queued, core_url);
}
