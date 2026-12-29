//! The ASH worker pool, on the page. A session claims workers for one
//! generation; workers end ten seconds after the last one that needed them. Any worker failure fails
//! the calls waiting on it.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;

use js_sys::{Array, Float32Array, Float64Array, Function, Int32Array, Object, Promise};
use wasm_bindgen::prelude::*;
use wasm_bindgen_futures::{spawn_local, JsFuture};
use web_sys::{ErrorEvent, Event, MessageEvent, Window, Worker, WorkerOptions};

use crate::core::Core;
use crate::js;
use crate::room::{Hp, RoomHeld};
use crate::state;
use crate::synth::{AZIMS, DF_HALF, ELEVS};

/// Starting them again takes about 75 ms, keeping them about 100 MB.
/// Discard idle workers aggressively after 2.5 s, and trim the pool down to
/// at most `WARM_KEEP` workers immediately when a session finishes.
const IDLE_MS: i32 = 2_500;
const WARM_KEEP: usize = 2;
/// Safety net only: a silently dead worker must not hang a generation.
const TASK_TIMEOUT_MS: i32 = 600_000;

struct Pending {
    resolve: Function,
    reject: Function,
    timer: i32,
}

type Handler<E> = Closure<dyn FnMut(E)>;

pub struct Rec {
    worker: Worker,
    failed: Cell<bool>,
    claimed: Cell<bool>,
    pending: RefCell<HashMap<u32, Pending>>,
    handlers: RefCell<Option<(Handler<MessageEvent>, Handler<Event>)>>,
}

#[derive(Default)]
struct Pool {
    recs: Vec<Rc<Rec>>,
    next_id: u32,
    sessions: u32,
    idle_timer: Option<i32>,
    idle: Option<Closure<dyn FnMut()>>,
    prewarmed: bool,
}

thread_local! {
    static POOL: RefCell<Pool> = RefCell::new(Pool::default());
}

fn pool<R>(f: impl FnOnce(&mut Pool) -> R) -> R {
    POOL.with(|p| f(&mut p.borrow_mut()))
}

fn window() -> Window {
    js_sys::global().unchecked_into()
}

/// One core stays free for the page. The calibration scales up to about 16.
fn target_count() -> u32 {
    let cores = js::num(&js::get(&js_sys::global(), "navigator"), "hardwareConcurrency");
    let cores = if cores >= 1.0 { cores as u32 } else { 2 };
    cores.saturating_sub(1).clamp(1, 16)
}

impl Rec {
    /// Give the worker the compiled core and, on isolated pages, the page's
    /// shared memory to take jobs from.
    fn share(&self) -> Result<(), JsValue> {
        let (module, core) = state::with(|h| (h.module.clone(), h.core.clone()));
        let Some(core) = core else { return Ok(()) };
        if self.failed.get() || !js::present(&module) {
            return Ok(());
        }
        self.worker.post_message(&js::object(&[("type", "initWasmModule".into()), ("module", module)]))?;
        let ctl = state::shared_control()?;
        if ctl != 0 {
            let msg = js::object(&[("type", "sharedJobs".into()), ("memory", core.memory().into()), ("ptr", ctl.into())]);
            self.worker.post_message(&msg)?;
        }
        Ok(())
    }

    fn deliver(&self, data: JsValue) {
        let id = js::num(&data, "id") as u32;
        let Some(p) = self.pending.borrow_mut().remove(&id) else { return };
        window().clear_timeout_with_handle(p.timer);
        let _ = if js::flag(&data, "ok") {
            p.resolve.call1(&JsValue::NULL, &data)
        } else {
            let msg = js::text(&data, "error");
            let msg = if msg.is_empty() { "ASH worker task failed".to_string() } else { msg };
            p.reject.call1(&JsValue::NULL, &js::error(msg))
        };
    }

    fn fail(&self, why: &str) {
        self.failed.set(true);
        let pending: Vec<Pending> = self.pending.borrow_mut().drain().map(|(_, p)| p).collect();
        for p in pending {
            window().clear_timeout_with_handle(p.timer);
            let _ = p.reject.call1(&JsValue::NULL, &js::error(why));
        }
        self.worker.terminate();
    }
}

fn spawn() -> Result<Rc<Rec>, JsValue> {
    let worker = {
        let options = WorkerOptions::new();
        options.set_name("ash"); // js/worker.js boots by name
        Worker::new_with_options(&state::with(|h| h.worker_url.clone()), &options)?
    };
    let rec = Rc::new(Rec {
        worker,
        failed: Cell::new(false),
        claimed: Cell::new(false),
        pending: RefCell::default(),
        handlers: RefCell::default(),
    });
    let weak = Rc::downgrade(&rec);
    let message = Handler::<MessageEvent>::new(move |e: MessageEvent| {
        if let Some(rec) = weak.upgrade() {
            rec.deliver(e.data());
        }
    });
    let weak = Rc::downgrade(&rec);
    let error = Handler::<Event>::new(move |e: Event| {
        let why = e.dyn_ref::<ErrorEvent>().map(|e| e.message()).unwrap_or_default();
        if let Some(rec) = weak.upgrade() {
            rec.fail(&if why.is_empty() { "ASH worker error".to_string() } else { format!("ASH worker error: {why}") });
        }
    });
    rec.worker.set_onmessage(Some(message.as_ref().unchecked_ref()));
    rec.worker.set_onerror(Some(error.as_ref().unchecked_ref()));
    rec.worker.set_onmessageerror(Some(error.as_ref().unchecked_ref()));
    *rec.handlers.borrow_mut() = Some((message, error));
    rec.share()?;
    Ok(rec)
}

/// Send a task; resolves with the reply.
fn post(rec: &Rc<Rec>, msg: Object, transfer: &[JsValue]) -> Promise {
    let rec = rec.clone();
    let transfer: Array = transfer.iter().cloned().collect();
    Promise::new(&mut |resolve, reject| {
        if rec.failed.get() {
            let _ = reject.call1(&JsValue::NULL, &js::error("ASH worker unavailable"));
            return;
        }
        let id = pool(|p| {
            p.next_id += 1;
            p.next_id
        });
        js::set(&msg, "id", id);
        let timer = window()
            .set_timeout_with_callback_and_timeout_and_arguments_1(&reject, TASK_TIMEOUT_MS, &js::error("ASH worker task timed out"))
            .unwrap_or(0);
        rec.pending.borrow_mut().insert(id, Pending { resolve, reject: reject.clone(), timer });
        if let Err(e) = rec.worker.post_message_with_transfer(&msg, &transfer) {
            let failed = rec.pending.borrow_mut().remove(&id);
            if let Some(p) = failed {
                window().clear_timeout_with_handle(p.timer);
                let _ = p.reject.call1(&JsValue::NULL, &e);
            }
        }
    })
}

async fn all(calls: Array) -> Result<Array, JsValue> {
    Ok(JsFuture::from(Promise::all(&calls)).await?.unchecked_into())
}

fn cancel_teardown() {
    if let Some(timer) = pool(|p| p.idle_timer.take()) {
        window().clear_timeout_with_handle(timer);
    }
}

pub fn terminate_all() {
    cancel_teardown();
    let recs = pool(|p| {
        p.prewarmed = false;
        std::mem::take(&mut p.recs)
    });
    for rec in recs {
        rec.fail("ASH worker pool terminated (idle)");
    }
}

/// End the workers now unless a session uses them.
pub fn terminate_idle() {
    if pool(|p| p.sessions) == 0 {
        terminate_all();
    }
}

/// Whether a session or a task needs the workers.
pub fn busy() -> bool {
    pool(|p| p.sessions > 0 || p.recs.iter().any(|r| !r.failed.get() && !r.pending.borrow().is_empty()))
}

fn schedule_teardown() {
    cancel_teardown();
    pool(|p| {
        let idle = p.idle.get_or_insert_with(|| {
            Closure::new(|| {
                pool(|p| p.idle_timer = None);
                // Retry later if they work.
                if busy() {
                    schedule_teardown();
                } else {
                    terminate_all();
                }
            })
        });
        p.idle_timer = window().set_timeout_with_callback_and_timeout_and_arguments_0(idle.as_ref().unchecked_ref(), IDLE_MS).ok();
    });
}

/// The live workers, topped up to `limit`.
fn ensure(limit: u32) -> Result<Vec<Rc<Rec>>, JsValue> {
    cancel_teardown();
    let have = pool(|p| {
        p.recs.retain(|r| !r.failed.get());
        p.recs.len() as u32
    });
    for _ in have..limit.min(target_count()) {
        let rec = spawn()?;
        pool(|p| p.recs.push(rec));
    }
    Ok(pool(|p| p.recs.clone()))
}

/// Workers hold one session's channel state, so concurrent sessions (a
/// generation and the background HRTF grid build) never share one: take idle
/// workers and start the rest.
fn claim(max: Option<u32>) -> Result<Vec<Rc<Rec>>, JsValue> {
    let count = max.unwrap_or_else(target_count).min(target_count()) as usize;
    let mut recs: Vec<Rc<Rec>> = ensure(count as u32)?.into_iter().filter(|r| !r.claimed.get()).take(count).collect();
    while recs.len() < count {
        let rec = spawn()?;
        pool(|p| p.recs.push(rec.clone()));
        recs.push(rec);
    }
    recs.iter().for_each(|r| r.claimed.set(true));
    Ok(recs)
}

/// Compile and start two workers ahead of the first generation.
pub fn prewarm() -> Result<(), JsValue> {
    if pool(|p| p.prewarmed && p.recs.iter().any(|r| !r.failed.get())) {
        return Ok(());
    }
    pool(|p| p.prewarmed = true);
    for rec in ensure(2)? {
        let reply = post(&rec, js::object(&[("type", "ping".into())]), &[]);
        spawn_local(async move {
            if let Err(e) = JsFuture::from(reply).await {
                js::log_warn(&format!("ASH worker prewarm failed: {}", js::message(&e)));
            }
        });
    }
    schedule_teardown();
    Ok(())
}

/// BS.1770 integrated loudness of the channels, measured in a worker.
pub async fn lufs(channels: &JsValue, fs: f64) -> Result<f64, JsValue> {
    let rec = ensure(1)?.into_iter().next().ok_or_else(|| js::error("ASH worker pool unavailable for LUFS measurement"))?;
    let copies: Vec<Float32Array> = (0..js::len(channels)).map(|c| Float32Array::new(&js::at(channels, c))).collect();
    let msg = js::object(&[("type", "lufs".into()), ("fs", fs.into()), ("channels", js::array(copies.iter().cloned()).into())]);
    let buffers: Vec<JsValue> = copies.iter().map(|a| a.buffer().into()).collect();
    let reply = JsFuture::from(post(&rec, msg, &buffers)).await;
    schedule_teardown();
    js::get(&reply?, "lufs").as_f64().ok_or_else(|| js::error("LUFS measurement failed in worker"))
}

/// Resampling plan of the grid build: polyphase taps, empty for no change.
pub struct Plan {
    pub up: u32,
    pub down: u32,
    pub half_len: u32,
    pub taps: Rc<Vec<f32>>,
}

pub struct RoomDone {
    pub pair: Float32Array,
    pub sum_db: f64,
    pub count: f64,
    /// Interleaved 65536-point half spectra of both ears, if wanted.
    pub spectra: Option<Float32Array>,
}

pub struct Session {
    recs: Vec<Rc<Rec>>,
    released: Cell<bool>,
    next: Cell<usize>,
}

impl Session {
    pub fn new(max: Option<u32>) -> Result<Session, JsValue> {
        let recs = claim(max)?;
        if recs.is_empty() {
            return Err(js::error("ASH WASM worker session unavailable (ash-core required)"));
        }
        pool(|p| p.sessions += 1);
        Ok(Session { recs, released: Cell::new(false), next: Cell::new(0) })
    }

    pub fn len(&self) -> usize {
        self.recs.len()
    }

    pub fn release(&self) {
        if self.released.replace(true) {
            return;
        }
        let active_sessions = pool(|p| {
            p.sessions = p.sessions.saturating_sub(1);
            p.sessions
        });
        // Keep at most WARM_KEEP workers warm for immediate follow-up edits;
        // terminate the rest right away to reclaim ~70-120 MB of WASM memory.
        let keep = if active_sessions == 0 { WARM_KEEP } else { target_count() as usize };
        for rec in &self.recs {
            rec.claimed.set(false);
            let drop_now = pool(|p| {
                let unclaimed = p.recs.iter().filter(|r| !r.claimed.get() && !r.failed.get()).count();
                if unclaimed > keep {
                    p.recs.retain(|r| !Rc::ptr_eq(r, rec));
                    true
                } else {
                    false
                }
            });
            if drop_now {
                rec.failed.set(true);
                rec.worker.terminate();
            } else if !rec.failed.get() {
                let _ = rec.worker.post_message(&js::object(&[("id", 0.into()), ("type", "reset".into())]));
            }
        }
        schedule_teardown();
    }

    fn worker(&self, i: usize) -> &Rc<Rec> {
        &self.recs[i % self.recs.len()]
    }

    /// Peak-align a shard of measurements; they stay in the worker for
    /// `grid_finish`. With `weight`, replies with their weighted dB sum
    /// instead of the aligned pairs.
    #[allow(clippy::too_many_arguments)]
    pub fn grid_pairs(&self, i: usize, ir: Float32Array, n_recv: u32, ir_len: u32, keep: u32, lp: &[f64], plan: &Plan, weight: Option<Int32Array>) -> Promise {
        let taps = Float32Array::from(&plan.taps[..]);
        let msg = js::object(&[
            ("type", "gridPairs".into()),
            ("ir", ir.clone().into()),
            ("nRecv", n_recv.into()),
            ("irLen", ir_len.into()),
            ("keep", keep.into()),
            ("lp", Float64Array::from(lp).into()),
            ("up", plan.up.into()),
            ("down", plan.down.into()),
            ("halfLen", plan.half_len.into()),
            ("taps", taps.into()),
            ("weight", weight.map_or(JsValue::NULL, JsValue::from)),
        ]);
        post(self.worker(i), msg, &[ir.buffer().into()])
    }

    /// Apply the grid EQ and LF suppression to the shard's pairs.
    pub fn grid_finish(&self, i: usize, fir: &[f32], sos: &[f64], zero_phase: bool) -> Promise {
        let msg = js::object(&[
            ("type", "gridFinish".into()),
            ("fir", Float32Array::from(fir).into()),
            ("sos", Float64Array::from(sos).into()),
            ("zeroPhase", zero_phase.into()),
        ]);
        post(self.worker(i), msg, &[])
    }

    /// Keep an output channel (before the EQ) in worker `i` for
    /// `render_channel`.
    pub fn render_input(&self, i: usize, channel: Float32Array) {
        let msg = js::object(&[("type", "renderInput".into()), ("channel", channel.clone().into())]);
        let reply = post(self.worker(i), msg, &[channel.buffer().into()]);
        // A failure surfaces in render_channel.
        spawn_local(async move {
            let _ = JsFuture::from(reply).await;
        });
    }

    pub fn render_channel(&self, i: usize, eq: &Float32Array) -> Promise {
        post(self.worker(i), js::object(&[("type", "renderChannel".into()), ("eq", eq.into())]), &[])
    }

    /// Room pairs `[2][nfft]` through fade, delay and LF high-pass, with the
    /// level sums of normalize_brir_band before the fade. Takes over the pairs.
    pub async fn filter_rooms(&self, pairs: &[Float32Array], fade: &[f64], fade_start: u32, delay: i32, hp: Option<&Hp>, spectra: bool) -> Result<Vec<RoomDone>, JsValue> {
        let calls = Array::new();
        for (g, pair) in pairs.iter().enumerate() {
            let msg = js::object(&[
                ("type", "roomFilter".into()),
                ("pair", pair.into()),
                ("fade", Float64Array::from(fade).into()),
                ("fadeStart", fade_start.into()),
                ("delay", delay.into()),
                ("sos", Float64Array::from(hp.map_or(&[][..], |h| &h.sos)).into()),
                ("fb", hp.is_some_and(|h| h.fb).into()),
                ("wantSpectra", spectra.into()),
            ]);
            calls.push(&post(self.worker(g), msg, &[pair.buffer().into()]));
        }
        Ok(all(calls)
            .await?
            .iter()
            .map(|r| RoomDone {
                pair: js::f32_array(js::get(&r, "pair")),
                sum_db: js::num(&r, "sumDb"),
                count: js::num(&r, "count"),
                spectra: Some(js::get(&r, "spectra")).filter(js::present).map(js::f32_array),
            })
            .collect())
    }

    /// DF average (dB per bin) over the engine's cells at elevation indices
    /// `elevs`. Cells are dealt out in azimuth order, so that each worker needs
    /// the spectra of few rooms.
    pub async fn df_calib_mean(&self, core: &Core, elevs: &[u32], room: &RoomHeld, hp: Option<&Hp>, n_fft: u32) -> Result<Vec<f64>, JsValue> {
        let cells = core.f32(core.engine_ptr(0)?, core.engine_len(0)? / 4);
        let bases = core.f32(core.engine_ptr(1)?, core.engine_len(1)? / 4);
        let gain = core.engine_scale()?;
        let workers = self.len() as u32;
        let stride = cells.length() / (ELEVS * AZIMS * 2);
        let n_elevs = elevs.len() as u32;
        let count = n_elevs * AZIMS; // ear pairs
        let calls = Array::new();
        for wi in 0..workers {
            let from = wi * count / workers;
            let n = (wi + 1) * count / workers - from;
            let part = Float32Array::new_with_length(n * 2 * stride);
            let mut channel = vec![-1i32; 2 * n as usize];
            let mut groups: Vec<u8> = Vec::new();
            for i in 0..n {
                let az = (from + i) / n_elevs;
                let ei = elevs[((from + i) % n_elevs) as usize];
                let at = (ei * AZIMS + az) * 2 * stride;
                part.set(&cells.subarray(at, at + 2 * stride), i * 2 * stride);
                if bases.length() == 0 {
                    continue;
                }
                let g = room.group_of_az[az as usize];
                let k = groups.iter().position(|&x| x == g).unwrap_or_else(|| {
                    groups.push(g);
                    groups.len() - 1
                });
                channel[2 * i as usize] = 2 * k as i32;
                channel[2 * i as usize + 1] = 2 * k as i32 + 1;
            }
            let base = Float32Array::new_with_length(groups.len() as u32 * 2 * 65536);
            for (k, &g) in groups.iter().enumerate() {
                for ear in 0..2 {
                    let at = (g as u32 * 2 + ear) * n_fft;
                    base.set(&bases.subarray(at, at + 65536), (k as u32 * 2 + ear) * 65536);
                }
            }
            let channel = Int32Array::from(&channel[..]);
            let msg = js::object(&[
                ("type", "dfSum".into()),
                ("cells", part.clone().into()),
                ("gain", gain.into()),
                ("channel", channel.clone().into()),
                ("bases", base.clone().into()),
                ("sos", Float64Array::from(hp.map_or(&[][..], |h| &h.sos)).into()),
                ("fb", hp.is_some_and(|h| h.fb).into()),
            ]);
            let buffers = [part.buffer().into(), channel.buffer().into(), base.buffer().into()];
            calls.push(&post(self.worker(wi as usize), msg, &buffers));
        }
        let mut avg = vec![0.0f64; DF_HALF];
        for reply in all(calls).await?.iter() {
            let sum = js::f32_array(js::get(&reply, "sumDb")).to_vec();
            avg.iter_mut().zip(sum).for_each(|(a, v)| *a += v as f64);
        }
        avg.iter_mut().for_each(|a| *a /= (count * 2) as f64);
        Ok(avg)
    }

    /// Stage the CTF reference matrix in every worker.
    pub async fn set_ctf_ref(&self, values: &Float32Array, n_ch: u32, n_samp: u32) -> Result<(), JsValue> {
        let calls = Array::new();
        for i in 0..self.len() {
            let msg = js::object(&[
                ("type", "setCtfRef".into()),
                ("values", values.into()),
                ("nCh", n_ch.into()),
                ("nSamp", n_samp.into()),
            ]);
            calls.push(&post(self.worker(i), msg, &[]));
        }
        all(calls).await.map(|_| ())
    }

    /// dB sum over reference directions, split over the workers, and the number
    /// of channels summed. Parts are added in index order.
    pub async fn ctf_db_sum_dirs(&self, dirs: &[i32]) -> Result<(Vec<f64>, f64), JsValue> {
        let chunk = dirs.len().div_ceil(self.len()).max(1);
        let calls = Array::new();
        for (i, part) in dirs.chunks(chunk).enumerate() {
            let msg = js::object(&[("type", "ctfDbSumDirs".into()), ("indices", Int32Array::from(part).into())]);
            calls.push(&post(self.worker(i), msg, &[]));
        }
        let mut sum = vec![0.0f64; DF_HALF];
        let mut count = 0.0;
        for reply in all(calls).await?.iter() {
            let part = js::f32_array(js::get(&reply, "sumDb")).to_vec();
            if part.len() != DF_HALF {
                return Err(js::error("ctfDbSumDirs: bad partial"));
            }
            sum.iter_mut().zip(part).for_each(|(s, v)| *s += v as f64);
            count += js::num(&reply, "count");
        }
        Ok((sum, count))
    }

    /// The parametric-EQ fit of the inverse curve, as an 8192-tap impulse.
    pub async fn parametric_eq(&self, inv: &[f64], low_hz: f64, high_hz: f64) -> Result<Vec<f32>, JsValue> {
        let curve = Float64Array::from(inv);
        let msg = js::object(&[
            ("type", "buildParametricEq".into()),
            ("lowHz", low_hz.into()),
            ("highHz", high_hz.into()),
            ("halfMagInv", curve.clone().into()),
        ]);
        let i = self.next.replace(self.next.get() + 1);
        let reply = JsFuture::from(post(self.worker(i), msg, &[curve.buffer().into()])).await?;
        let impulse = js::f32_array(js::get(&reply, "impulse"));
        if impulse.length() != 8192 || !js::num(&reply, "cost").is_finite() {
            return Err(js::error("buildParametricEq: bad result"));
        }
        Ok(impulse.to_vec())
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        self.release();
    }
}

/// The workers of one generation: claimed when first needed, released with it.
pub struct Workers {
    max: Option<u32>,
    session: RefCell<Option<Rc<Session>>>,
}

impl Workers {
    pub fn new(max: Option<u32>) -> Workers {
        Workers { max, session: RefCell::new(None) }
    }

    pub fn get(&self) -> Result<Rc<Session>, JsValue> {
        if let Some(session) = self.peek() {
            return Ok(session);
        }
        let session = Rc::new(Session::new(self.max)?);
        *self.session.borrow_mut() = Some(session.clone());
        Ok(session)
    }

    pub fn peek(&self) -> Option<Rc<Session>> {
        self.session.borrow().clone()
    }
}
