//! ASH BRIR generation host: the orchestration of the ash-core engine (grid,
//! room, calibration, EQ design, export), its worker pool and shared-memory
//! jobs. The page (index.html) loads this as the `ashHost` global; workers load
//! it from js/worker.js. Dataset loading and UI stay on the page, reached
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
/// `ensureRoomSectors`, `resample`, `fetchNpy`, `forgetNpy`, `warn`).
#[wasm_bindgen]
pub fn configure(worker_url: String, hooks: &JsValue) -> Result<(), JsValue> {
    let hooks = state::Hooks::new(hooks)?;
    state::with(|h| {
        h.worker_url = worker_url;
        h.hooks = Some(hooks);
    });
    Ok(())
}

/// Set up WebGPU when the page is next idle. Its device and upload memory take
/// about 10 MB, so only once generations are likely.
#[wasm_bindgen(js_name = startGpu)]
pub fn start_gpu_when_idle() -> Result<(), JsValue> {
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

/// Let go of the main-thread instance, so that its memory can be collected.
pub fn forget_core() -> bool {
    state::forget_core()
}

/// Whether the core should be instantiated with shared memory.
#[wasm_bindgen(js_name = canShare)]
pub fn can_share() -> bool {
    state::can_share()
}

/// The ash-core module with its memory declared shared.
#[wasm_bindgen(js_name = sharedMemoryModule)]
pub fn shared_memory_module(module: &js_sys::Uint8Array) -> Result<js_sys::Uint8Array, JsValue> {
    // Only the start comes in here: memory taken for the whole module (2 MB) would
    // stay for good.
    let start = module.subarray(0, module.length().min(65536)).to_vec();
    let (start, rest) =
        shared::shared_memory_start(&start).ok_or_else(|| js::error("ash-core has no memory section"))?;
    let rest = module.subarray(rest as u32, module.length());
    let out = js_sys::Uint8Array::new_with_length(start.len() as u32 + rest.length());
    out.subarray(0, start.len() as u32).copy_from(&start);
    out.set(&rest, start.len() as u32);
    Ok(out)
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

/// Forget what EQ and gain edits reuse (for tests).
#[wasm_bindgen(js_name = dropEdits)]
pub fn drop_edits() {
    state::with(|h| h.drop_edits());
}

/// End idle workers and WebGPU, about 60 MB. What edits of the last generation
/// reuse stays; the next generation starts them again.
#[wasm_bindgen(js_name = releaseHelpers)]
pub fn release_helpers() {
    gpu::stop();
    pool::terminate_idle();
}

/// Free what is only kept to make the next generation fast, WebGPU and idle
/// workers included. The listener's grid stays (`release_grid`).
#[wasm_bindgen(js_name = releaseCaches)]
pub fn release_caches() {
    release_helpers();
    state::with(|h| h.release());
}

/// Free the listener's grid kept over a release.
pub fn release_grid() {
    state::with(|h| h.drop_spare_grid());
}

#[wasm_bindgen(js_name = terminateWorkers)]
pub fn terminate_workers() {
    pool::terminate_all();
}

/// Run the task loop of a worker (called by js/worker.js).
#[wasm_bindgen(js_name = workerStart)]
pub fn worker_start(queued: js_sys::Array, core_url: String) {
    worker::start(queued, core_url);
}
