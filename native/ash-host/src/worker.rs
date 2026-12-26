//! The worker side: one ash-core instance per worker, driven by the page's
//! messages (`pool.rs`) and, on isolated pages, its shared-memory jobs. There
//! is no JS fallback: a task that fails replies with its error.

use std::cell::RefCell;

use js_sys::{Array, Atomics, Float32Array, Object, Promise, Uint8Array, WebAssembly};
use wasm_bindgen::prelude::*;
use wasm_bindgen_futures::{future_to_promise, spawn_local, JsFuture};
use web_sys::{DedicatedWorkerGlobalScope, MessageEvent, Response};

use crate::core::Core;
use crate::js;
use crate::shared::{self, Buffers, CTL_WORDS};
use crate::synth::DF_HALF;

#[derive(Default)]
struct State {
    core: Option<Core>,
    loading: Option<Promise>,
    /// The page's compiled module, if it arrived before the first task.
    module: JsValue,
    core_url: String,
    /// Resident measurements (gridPairs).
    n_pairs: u32,
    /// Input for renderChannel (renderInput).
    channel: Option<Float32Array>,
    /// Channels of the staged CTF reference.
    ctf_nch: u32,
}

thread_local! {
    static STATE: RefCell<State> = RefCell::new(State::default());
}

fn state<R>(f: impl FnOnce(&mut State) -> R) -> R {
    STATE.with(|s| f(&mut s.borrow_mut()))
}

fn scope() -> DedicatedWorkerGlobalScope {
    js_sys::global().unchecked_into()
}

/// Take over the message handling from the boot script, replaying what arrived
/// meanwhile.
pub fn start(queued: Array, core_url: String) {
    state(|s| s.core_url = core_url);
    let handler = Closure::<dyn FnMut(MessageEvent)>::new(|e: MessageEvent| dispatch(e.data()));
    scope().set_onmessage(Some(handler.as_ref().unchecked_ref()));
    handler.forget();
    queued.iter().for_each(dispatch);
}

fn dispatch(m: JsValue) {
    match js::text(&m, "type").as_str() {
        "sharedJobs" => spawn_local(serve_shared(js::get(&m, "memory"), js::num(&m, "ptr") as u32)),
        "initWasmModule" => {
            state(|s| {
                if !js::present(&s.module) {
                    s.module = js::get(&m, "module");
                }
            });
            spawn_local(async {
                if let Err(e) = core().await {
                    js::log_warn(&format!("ash-core WASM unavailable: {}", js::message(&e)));
                }
            });
        }
        _ => spawn_local(run(m)),
    }
}

async fn load() -> Result<JsValue, JsValue> {
    let (module, url) = state(|s| (s.module.clone(), s.core_url.clone()));
    let exports = if js::present(&module) {
        let module: WebAssembly::Module = module.unchecked_into();
        let instance: WebAssembly::Instance =
            JsFuture::from(WebAssembly::instantiate_module(&module, &Object::new())).await?.unchecked_into();
        instance.exports()
    } else {
        let response: Response = JsFuture::from(scope().fetch_with_str(&url)).await?.unchecked_into();
        if !response.ok() {
            return Err(js::error(format!("ash-core fetch failed ({})", response.status())));
        }
        let bytes = JsFuture::from(response.array_buffer()?).await?;
        let bytes = Uint8Array::new(&bytes).to_vec();
        let pair = JsFuture::from(WebAssembly::instantiate_buffer(&bytes, &Object::new())).await?;
        js::get(&pair, "instance").unchecked_into::<WebAssembly::Instance>().exports()
    };
    let core = Core::new(exports.into())?;
    core.init()?;
    state(|s| s.core = Some(core));
    Ok(JsValue::UNDEFINED)
}

/// The worker's core, instantiated on first use.
async fn core() -> Result<Core, JsValue> {
    if let Some(core) = state(|s| s.core.clone()) {
        return Ok(core);
    }
    let loading = state(|s| s.loading.get_or_insert_with(|| future_to_promise(load())).clone());
    JsFuture::from(loading).await?;
    state(|s| s.core.clone()).ok_or_else(|| js::error("ash-core WASM unavailable"))
}

/// Run every batch the page puts into its shared memory.
async fn serve_shared(memory: JsValue, ptr: u32) {
    let served: Result<(), JsValue> = async {
        let core = core().await?;
        let memory: WebAssembly::Memory = memory.unchecked_into();
        let ctl = js_sys::Int32Array::new_with_byte_offset_and_length(&memory.buffer(), ptr, CTL_WORDS);
        let mut own = Buffers::default();
        loop {
            let batch = Atomics::load(&ctl, 0)?;
            shared::run_jobs(&core, &mut own, &memory, &ctl, &mut || {})?;
            let wait = Atomics::wait_async(&ctl, 0, batch)?;
            if js::flag(&wait, "async") {
                js::settle(js::get(&wait, "value")).await?;
            }
        }
    }
    .await;
    if let Err(e) = served {
        js::log_error(&format!("ASH shared jobs stopped: {}", js::message(&e)));
    }
}

async fn run(m: JsValue) {
    let id = js::get(&m, "id");
    let done = match core().await {
        Ok(core) => task(&core, &m),
        Err(e) => Err(e),
    };
    let (reply, transfer) = match done {
        Ok((reply, transfer)) => {
            js::set(&reply, "id", id);
            js::set(&reply, "ok", true);
            (reply, transfer)
        }
        Err(e) => {
            let reply = js::object(&[("id", id), ("ok", false.into()), ("error", js::message(&e).into())]);
            (reply, Array::new())
        }
    };
    if let Err(e) = scope().post_message_with_transfer(&reply, &transfer) {
        js::log_error(&format!("ASH worker reply failed: {}", js::message(&e)));
    }
}

/// A reply and the buffers it hands over.
type Reply = Result<(Object, Array), JsValue>;

fn reply(pairs: &[(&str, JsValue)], transfer: &[&JsValue]) -> Reply {
    Ok((js::object(pairs), transfer.iter().map(|v| js::get(v, "buffer")).collect()))
}

/// The resident measurements `[n][2][256]`, copied out.
fn pairs_reply(core: &Core, ptr: u32, n: u32) -> Reply {
    let pairs: JsValue = core.f32(ptr, n * 512).slice(0, n * 512).into();
    reply(&[("pairs", pairs.clone())], &[&pairs])
}

fn task(core: &Core, m: &JsValue) -> Reply {
    let value = |k: &str| js::get(m, k);
    let number = |k: &str| js::num(m, k);
    let mut s = core.scratch();
    match js::text(m, "type").as_str() {
        "ping" => reply(&[], &[]),
        "reset" => {
            core.init()?;
            state(|s| {
                s.channel = None;
                s.ctf_nch = 0;
            });
            reply(&[], &[])
        }
        // Peak-align the measurements in `ir`; they stay resident for
        // gridFinish. With `weight`, sum their dB spectra; else return them.
        "gridPairs" => {
            let (ir, ir_elems) = s.js_f32(&value("ir"))?;
            let (lp, lp_len) = s.js_f64(&value("lp"))?;
            let taps = value("taps");
            let (taps, n_taps) = if js::len(&taps) > 0 { s.js_f32(&taps)? } else { (0, 0) };
            let (n_recv, ir_len) = (number("nRecv") as u32, number("irLen") as u32);
            let n = ir_elems / (n_recv * ir_len);
            let up = if n_taps > 0 { number("up") as u32 } else { 0 };
            let ptr = core.pairs_load(
                ir,
                ir_elems,
                n_recv,
                ir_len,
                number("keep") as u32,
                lp,
                lp_len / 5,
                taps,
                n_taps,
                up,
                number("down") as u32,
                number("halfLen") as u32,
            )?;
            state(|s| s.n_pairs = n);
            let weight = value("weight");
            if !js::present(&weight) {
                return pairs_reply(core, ptr, n);
            }
            let weight = s.i32(&js_sys::Int32Array::new(&weight).to_vec())?;
            let out = s.alloc(DF_HALF as u32 * 4)?;
            core.pairs_db_sum(weight, n, out)?;
            let sum: JsValue = core.f32(out, DF_HALF as u32).slice(0, DF_HALF as u32).into();
            reply(&[("sumDb", sum.clone())], &[&sum])
        }
        "gridFinish" => {
            let (fir, fir_len) = s.js_f32(&value("fir"))?;
            let (sos, sos_len) = s.js_f64(&value("sos"))?;
            let ptr = core.pairs_finish(fir, fir_len, sos, sos_len / 5, js::flag(m, "zeroPhase") as i32)?;
            pairs_reply(core, ptr, state(|s| s.n_pairs))
        }
        "renderInput" => {
            state(|s| s.channel = Some(js::f32_array(value("channel"))));
            reply(&[], &[])
        }
        "renderChannel" => {
            let channel = state(|s| s.channel.take()).ok_or_else(|| js::error("renderChannel without an input"))?;
            let n = channel.length();
            let (x, _) = s.js_f32(&channel)?;
            let (h, h_len) = s.js_f32(&value("eq"))?;
            let out = s.alloc(n * 4)?;
            core.convolve_f32(x, n, h, h_len, out, n)?;
            channel.set(&core.f32(out, n), 0);
            let channel: JsValue = channel.into();
            reply(&[("channel", channel.clone())], &[&channel])
        }
        "roomFilter" => {
            let pair = js::f32_array(value("pair"));
            let n = pair.length() / 2;
            let (p, _) = s.js_f32(&pair)?;
            let (fade, fade_len) = s.js_f64(&value("fade"))?;
            let (sos, sos_len) = s.js_f64(&value("sos"))?;
            let sums = s.alloc(24)?;
            let want_spectra = js::flag(m, "wantSpectra");
            let spectra = if want_spectra { s.alloc(4 * DF_HALF as u32 * 4)? } else { 0 };
            core.room_pair(
                p,
                n,
                n,
                fade,
                fade_len,
                number("fadeStart") as u32,
                number("delay") as i32,
                sos,
                sos_len / 5,
                js::flag(m, "fb") as i32,
                spectra,
                0,
                sums,
            )?;
            let sums = core.f64(sums, 3).to_vec();
            pair.set(&core.f32(p, 2 * n), 0);
            let pair: JsValue = pair.into();
            let (sum_db, count) = (("sumDb", sums[0].into()), ("count", sums[1].into()));
            if !want_spectra {
                return reply(&[("pair", pair.clone()), sum_db, count], &[&pair]);
            }
            let len = 4 * DF_HALF as u32;
            let spectra: JsValue = core.f32(spectra, len).slice(0, len).into();
            reply(&[("pair", pair.clone()), sum_db, count, ("spectra", spectra.clone())], &[&pair, &spectra])
        }
        "buildParametricEq" => {
            let (curve, len) = s.js_f64(&value("halfMagInv"))?;
            let out = s.alloc(8192 * 4)?;
            let cost = core.build_parametric_eq(curve, len, number("lowHz"), number("highHz"), out, 8192)?;
            let impulse: JsValue = core.f32(out, 8192).slice(0, 8192).into();
            reply(&[("impulse", impulse.clone()), ("cost", cost.into())], &[&impulse])
        }
        "lufs" => {
            let fs = number("fs");
            let channels = value("channels");
            let first = js::at(&channels, 0);
            let second = Some(js::at(&channels, 1)).filter(js::present).unwrap_or_else(|| first.clone());
            let coeffs = s.alloc(80)?;
            core.bs1770_coeffs(fs, coeffs)?;
            let (c0, len) = s.js_f32(&first)?;
            let (c1, _) = s.js_f32(&second)?;
            let lufs = core.lufs(c0, c1, len, fs as i32, coeffs)?;
            reply(&[("lufs", lufs.into())], &[])
        }
        "dfSum" => {
            let (cells, cells_len) = s.js_f32(&value("cells"))?;
            let channel = js_sys::Int32Array::new(&value("channel")).to_vec();
            let channel_ptr = s.i32(&channel)?;
            let (bases, bases_len) = s.js_f32(&value("bases"))?;
            let (sos, sos_len) = s.js_f64(&value("sos"))?;
            let out = s.alloc(DF_HALF as u32 * 4)?;
            core.df_sum(
                cells,
                cells_len,
                number("gain") as f32,
                channel_ptr,
                channel.len() as u32,
                bases,
                bases_len / 65536,
                sos,
                sos_len / 5,
                js::flag(m, "fb") as i32,
                out,
            )?;
            let sum: JsValue = core.f32(out, DF_HALF as u32).slice(0, DF_HALF as u32).into();
            reply(&[("sumDb", sum.clone())], &[&sum])
        }
        "setCtfRef" => {
            let (values, len) = s.js_f32(&value("values"))?;
            let n_ch = number("nCh") as u32;
            core.set_ctf_ref(values, len, n_ch, number("nSamp") as u32)?;
            state(|s| s.ctf_nch = n_ch);
            reply(&[], &[])
        }
        "ctfDbSumDirs" => {
            let dirs = js_sys::Int32Array::new(&value("indices")).to_vec();
            let ptr = s.i32(&dirs)?;
            let out = s.alloc(DF_HALF as u32 * 4)?;
            core.ctf_db_sum_dirs(ptr, dirs.len() as u32, out)?;
            let sum: JsValue = core.f32(out, DF_HALF as u32).slice(0, DF_HALF as u32).into();
            let count = dirs.len() as u32 * state(|s| s.ctf_nch);
            reply(&[("sumDb", sum.clone()), ("count", count.into())], &[&sum])
        }
        other => Err(js::error(format!("Unknown ASH worker task: {other}"))),
    }
}
