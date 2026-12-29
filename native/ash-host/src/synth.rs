//! BRIR generation over the engine: the port of tempora's
//! `synthesizeAsh4chBrir` (itself upstream `generate_integrated_brir` and
//! `export_brir`, at 44.1 kHz; the export rate only resamples the result).
//! The page reads the settings and loads the datasets; this runs the rest.

use std::cell::RefCell;
use std::future::{poll_fn, Future};
use std::pin::pin;
use std::rc::Rc;
use std::task::Poll;

use js_sys::{Array, Float32Array, Function, Math, Promise, Uint8Array};
use wasm_bindgen::prelude::*;
use wasm_bindgen_futures::JsFuture;

use crate::core::Core;
use crate::gpu;
use crate::grid::{self, Built, Ctf, CtfKind, GridCache, GridOpts, Report};
use crate::js;
use crate::pool::Workers;
use crate::room::{self, Hp, RoomParams, SPECTRA_BYTES};
use crate::shared::{self, GridArgs, Kind};
use crate::state;

pub const ELEVS: u32 = 25; // -60..60 step 5
pub const AZIMS: u32 = 72; // 0..355 step 5
pub const HRIR: u32 = 256;
pub const DF_HALF: usize = 32769;
const FS: f64 = 44100.0;

/// Upstream AZ_ANGLES_ALL_WAV_CIRC (channel_config_azimuths.csv "yes" set).
const POST_AZIMS_CIRC: [u32; 34] = [
    0, 5, 15, 20, 25, 30, 35, 40, 45, 60, 75, 90, 105, 120, 135, 150, 165, 180, 195, 210, 225, 240, 255, 270, 285, 300,
    315, 320, 325, 330, 335, 340, 345, 355,
];

pub fn round_half_even(x: f64) -> f64 {
    let f = x.floor();
    let diff = x - f;
    if diff > 0.5 || (diff == 0.5 && f % 2.0 != 0.0) {
        f + 1.0
    } else {
        f
    }
}

/// Elevations averaged in the diffuse-field calibration.
fn process_elevs(spatial_res: u32) -> Vec<i32> {
    let step = if spatial_res == 0 { 15 } else { 5 };
    (-60..=60).step_by(step).collect()
}

/// Elevations and azimuths of the export peak scan.
fn post_grid(spatial_res: u32) -> (Vec<i32>, Vec<u32>) {
    if spatial_res == 2 {
        return ((-60..=60).step_by(5).collect(), (0..360).step_by(5).collect());
    }
    let mut azims: Vec<u32> = POST_AZIMS_CIRC.into_iter().chain((0..360).step_by(15)).collect();
    azims.sort_unstable();
    azims.dedup();
    let elevs = if spatial_res == 1 {
        vec![-45, -30, -15, -10, -5, 0, 5, 10, 15, 30, 45]
    } else {
        vec![-30, -15, 0, 15, 30]
    };
    (elevs, azims)
}

/// Result of the stages before the EQ design, kept for the next generation.
pub struct Prepared {
    key: String,
    /// Listener, room and LF-extension rows it was made from.
    refs: [JsValue; 3],
    ctf: Option<Rc<Ctf>>,
    avg_mag_b: f64,
    crop_index: u32,
    avg_db: Vec<f64>,
}

#[derive(Clone, Copy)]
struct Speaker {
    az: f64,
    elev: f64,
    gain_db: f64,
}

/// The settings of one generation, already clamped by the page.
struct Job {
    sofa: JsValue,
    room: JsValue,
    sub_rows: JsValue,
    eq_firs: JsValue,
    progress: Function,
    n_fft: u32,
    order_crossover: u32,
    fade_start_ms: f64,
    meas_rt60_ms: f64,
    er_delay: i32,
    fl: Speaker,
    fr: Speaker,
    spatial_res: u32,
    force_sym: String,
    direct_gain_db: f64,
    grid_scale: f64,
    fb: bool,
    use_sub: bool,
    lf_xover: f64,
    tail_crop_db: f64,
    max_out_len: u32,
    grid: GridOpts,
    df_mode: String,
    calib_method: String,
    calib_low_hz: f64,
    calib_high_hz: f64,
    calib_smooth_n: f64,
    calib_factor: f64,
    fir_len: f64,
    /// Local-only room targets, as biquads after the EQ.
    legacy: Vec<f64>,
    export_fs: f64,
    /// Extra directions (azimuth, elevation) for the surround set.
    capture: Option<Vec<(f64, f64)>>,
    capture_gains_db: JsValue,
    /// Generate ahead of the request: keep the outputs, publish nothing.
    early: bool,
}

impl Job {
    fn new(j: &JsValue) -> Result<Job, JsValue> {
        let speaker = |k: &str| {
            let v = js::get(j, k);
            Speaker { az: js::num(&v, "azDeg"), elev: js::num(&v, "elevDeg"), gain_db: js::num(&v, "gainDb") }
        };
        let clamp = |v: f64, lo: f64, hi: f64| if v.is_finite() { v.clamp(lo, hi) } else { 0.0 };
        let dirs = js::get(j, "captureDirs");
        let capture = (js::present(&dirs) && js::len(&dirs) > 0).then(|| {
            (0..js::len(&dirs))
                .map(|i| {
                    let d = js::at(&dirs, i);
                    (clamp(js::num(&d, "azimDeg"), 0.0, 355.0), clamp(js::num(&d, "elevDeg"), -60.0, 60.0))
                })
                .collect()
        });
        let legacy = js::get(j, "legacy");
        Ok(Job {
            sofa: js::get(j, "sofa"),
            room: js::get(j, "room"),
            sub_rows: js::get(j, "subRows"),
            eq_firs: js::get(j, "eqFirs"),
            progress: js::get(j, "progress").dyn_into().map_err(|_| js::error("missing progress callback"))?,
            n_fft: js::num(j, "nFft") as u32,
            order_crossover: js::num(j, "orderCrossover") as u32,
            fade_start_ms: js::num(j, "fadeStartMs"),
            meas_rt60_ms: js::num(j, "measRt60Ms"),
            er_delay: js::num(j, "erDelaySmp") as i32,
            fl: speaker("spkFl"),
            fr: speaker("spkFr"),
            spatial_res: js::num(j, "spatialRes") as u32,
            force_sym: js::text(j, "forceSym"),
            direct_gain_db: js::num(j, "directGainDb"),
            grid_scale: js::num(j, "gridScale"),
            fb: js::flag(j, "fbFiltering"),
            use_sub: js::flag(j, "useSub"),
            lf_xover: js::num(j, "lfXover"),
            tail_crop_db: js::num(j, "tailCropDb"),
            max_out_len: js::num(j, "maxOutLen") as u32,
            grid: GridOpts::from_js(&js::get(j, "grid")),
            df_mode: js::text(j, "dfMode"),
            calib_method: js::text(j, "calibMethod"),
            calib_low_hz: js::num(j, "calibLowHz"),
            calib_high_hz: js::num(j, "calibHighHz"),
            calib_smooth_n: js::num(j, "calibSmoothN"),
            calib_factor: js::num(j, "calibFactor"),
            fir_len: js::num(j, "firLen"),
            legacy: if js::present(&legacy) { js::f64_vec(&legacy) } else { Vec::new() },
            export_fs: js::num(j, "exportFs"),
            capture,
            capture_gains_db: js::get(j, "capturePairGainsDb"),
            early: js::flag(j, "early"),
        })
    }

    async fn say(&self, pct: f64, label: &str) -> Result<(), JsValue> {
        js::settle(js::call(&self.progress, &[pct.into(), label.into()])?).await.map(|_| ())
    }
}

thread_local! {
    /// Generations share one engine, so they run one at a time.
    static TAIL: RefCell<Option<Promise>> = const { RefCell::new(None) };
}

/// Await both futures, polling them concurrently.
async fn join<A: Future, B: Future>(a: A, b: B) -> (A::Output, B::Output) {
    let (mut a, mut b) = (pin!(a), pin!(b));
    let (mut ra, mut rb) = (None, None);
    poll_fn(|cx| {
        if ra.is_none() {
            if let Poll::Ready(v) = a.as_mut().poll(cx) {
                ra = Some(v);
            }
        }
        if rb.is_none() {
            if let Poll::Ready(v) = b.as_mut().poll(cx) {
                rb = Some(v);
            }
        }
        if ra.is_some() && rb.is_some() {
            Poll::Ready(())
        } else {
            Poll::Pending
        }
    })
    .await;
    (ra.expect("ready"), rb.expect("ready"))
}

/// Jobs per grid block of measurements.
const PER_JOB: u32 = 24;

/// A grid batch on shared memory: its result is a view of the engine's grid.
struct SharedGrid {
    sofa: JsValue,
    key: String,
    /// The engine's filtered cells (0 = not filtered) and the bytes of them
    /// each job fills.
    cells: u32,
    cell_bytes: u32,
    job_bytes: u32,
    jobs: u32,
    dst: u32,
    len: u32,
}

impl SharedGrid {
    fn finish(self, core: &Core) -> Result<(), JsValue> {
        if self.cells != 0 {
            core.engine_cells_ready()?;
        }
        let built = Built { flat: core.f32(self.dst, self.len), ctf: None };
        state::set_held_grid(built.flat.clone().into());
        state::with(|h| h.grid_cache = Some(GridCache { src: self.sofa, key: self.key, built }));
        Ok(())
    }
}

/// Post the grid jobs for a precompiled grid, or None if it needs the message
/// path. The workers also run the LF high-pass, unless mirrored cells are heard.
fn post_shared_grid(core: &Core, ctl: u32, sofa: &JsValue, opts: &GridOpts, hp: Option<&Hp>, mirrored: bool) -> Result<Option<SharedGrid>, JsValue> {
    if js::num(sofa, "fs") != FS || !grid::is_standard(sofa, opts) {
        return Ok(None);
    }
    let src = state::with(|h| h.grid_source(core, sofa))?;
    if src == 0 {
        return Ok(None);
    }
    let lp = core.butterworth(10000.0, FS, 8, false)?;
    let dirs = js::num(sofa, "nMeasurements") as u32;
    let n_recv = js::num(sofa, "nReceivers") as u32;
    let ir_len = js::num(sofa, "irLen") as u32;
    let buffer = |name: &'static str, bytes: u32| state::with(|h| h.own.get(core, name, bytes));
    let lp_ptr = buffer("gridLp", lp.len() as u32 * 8)?;
    core.f64(lp_ptr, lp.len() as u32).copy_from(&lp);
    let dst = core.engine_grid_ptr()?;
    let sos = hp.map_or(&[][..], |h| &h.sos);
    let fb = u32::from(hp.is_some_and(|h| h.fb));
    let hp_ptr = buffer("gridHp", (sos.len() as u32 * 8).max(8))?;
    core.f64(hp_ptr, sos.len() as u32).copy_from(sos);
    let hp_sec = sos.len() as u32 / 5;
    let cells = if mirrored { 0 } else { core.engine_cells_alloc(hp_ptr, hp_sec, fb as i32)? };
    let stride = HRIR + core.engine_modes(0)?;
    let args = GridArgs {
        src,
        dirs,
        per_job: PER_JOB,
        n_recv,
        ir_len,
        keep: HRIR.min(ir_len),
        lp: lp_ptr,
        n_sec: lp.len() as u32 / 5,
        dst,
        cells,
        stride,
        stats: if cells != 0 { core.engine_stats_ptr()? } else { 0 },
        hp: hp_ptr,
        hp_sec,
        fb,
    };
    let pages = (js::num(&core.buffer(), "byteLength") / 65536.0) as u32;
    let jobs = dirs.div_ceil(PER_JOB);
    shared::post_jobs(&state::ctl_view(core, ctl), Kind::Grid, args.words(), jobs, pages)?;
    Ok(Some(SharedGrid {
        sofa: sofa.clone(),
        key: opts.key(),
        cells,
        cell_bytes: if cells != 0 { dirs * 8 * stride } else { 0 },
        job_bytes: PER_JOB * 8 * stride,
        jobs,
        dst,
        len: dirs * 2 * HRIR,
    }))
}

/// Part of a batch's result that also goes to the GPU: job `i` fills
/// `job_bytes` at `i * job_bytes` of `ptr`.
struct Part {
    kind: Kind,
    jobs: u32,
    ptr: u32,
    bytes: u32,
    job_bytes: u32,
    dst: Uint8Array,
}

/// Build a new grid and room in shared memory, as far as the page and the
/// datasets allow; the normal stages then find them ready. Finished parts go
/// into WebGPU's upload memory meanwhile; `cells_key` is the key of the cells
/// there, None if the GPU does not take the full grid.
#[allow(clippy::too_many_arguments)]
async fn build_shared(
    core: &Core,
    job: &Job,
    room: &JsValue,
    p: &RoomParams,
    hp: Option<&Hp>,
    mirrored: bool,
    gpu: bool,
    cells_key: Option<&dyn Fn() -> String>,
    workers: &Workers,
) -> Result<(), JsValue> {
    if state::shared_control()? == 0 {
        return Ok(());
    }
    let grid_key = job.grid.key();
    let new_grid = !state::with(|h| {
        h.grid_cache.as_ref().is_some_and(|c| js::same(&c.src, &job.sofa) && c.key == grid_key)
    });
    let new_room = js::present(room) && !room::is_held(room, &room::key(room, p, hp), gpu);
    let hooks = state::hooks()?;
    if new_grid {
        js::settle(js::call(&hooks.ensure_sofa_ir, std::slice::from_ref(&job.sofa))?).await?;
    }
    if new_room {
        js::settle(js::call(&hooks.ensure_room_sectors, std::slice::from_ref(room))?).await?;
    }
    if new_grid || new_room {
        workers.get()?;
    }
    // No await from here on: the engine's buffers are being rewritten.
    let ctl = state::shared_control()?;
    let room_batch = if new_room { room::post_shared(core, ctl, room, p, hp, gpu)? } else { None };
    if room_batch.is_some() {
        state::with(|h| h.held_room = None);
    }
    let grid_batch = if new_grid { post_shared_grid(core, ctl, &job.sofa, &job.grid, hp, mirrored)? } else { None };
    if grid_batch.is_some() {
        state::with(|h| {
            h.grid_cache = None;
            h.held_grid = JsValue::UNDEFINED;
        });
    }
    if room_batch.is_none() && grid_batch.is_none() {
        return Ok(());
    }
    let send_grid = grid_batch.as_ref().is_some_and(|g| g.cells != 0) && cells_key.is_some();
    let grid_bytes = grid_batch.as_ref().filter(|_| send_grid).map_or(0, |g| g.cell_bytes);
    let room_bytes = room_batch.as_ref().map_or(0, |r| r.groups() * SPECTRA_BYTES);
    let upload = if gpu { gpu::open_upload(grid_bytes, room_bytes)? } else { None };
    let mut parts = Vec::new();
    if let Some(upload) = &upload {
        if let Some(g) = grid_batch.as_ref().filter(|_| send_grid) {
            let dst = upload.cells.clone();
            parts.push(Part { kind: Kind::Grid, jobs: g.jobs, ptr: g.cells, bytes: g.cell_bytes, job_bytes: g.job_bytes, dst });
        }
        if let Some(r) = &room_batch {
            let dst = upload.room.clone();
            parts.push(Part { kind: Kind::Room, jobs: r.groups(), ptr: r.spec, bytes: room_bytes, job_bytes: SPECTRA_BYTES, dst });
        }
    }
    let view = state::ctl_view(core, ctl);
    let memory = core.memory();
    let mut waiting: Vec<(usize, u32)> = parts.iter().enumerate().flat_map(|(p, part)| (0..part.jobs).map(move |i| (p, i))).collect();
    let mut copy_done = || {
        waiting.retain(|&(p, i)| {
            let part = &parts[p];
            if !shared::is_done(&view, part.kind, i).unwrap_or(false) {
                return true;
            }
            let at = i * part.job_bytes;
            part.dst.set(&core.u8(part.ptr + at, part.job_bytes.min(part.bytes - at)), at);
            false
        });
    };
    let ran = state::with(|h| shared::run_jobs(core, &mut h.own, &memory, &view, &mut copy_done))
        .and_then(|()| shared::finish_jobs(&view, &mut copy_done));
    if let Err(e) = ran {
        // Surfaces as a failed generation; the next one uses worker messages.
        state::with(|h| h.shared_broken = true);
        return Err(e);
    }
    let held = match room_batch {
        Some(batch) => Some(batch.finish(core)?),
        None => None,
    };
    if let Some(batch) = grid_batch {
        batch.finish(core)?;
    }
    if let Some(upload) = upload.filter(|_| send_grid || held.is_some()) {
        upload.send(cells_key.filter(|_| send_grid).map(|key| key()), held)?;
        // Commands leave the page only once it returns to the event loop.
        let scheduler = js::get(&js_sys::global(), "scheduler");
        if js::get(&scheduler, "yield").is_function() {
            js::settle(js::method(&scheduler, "yield", &[])?).await?;
        }
    }
    Ok(())
}

/// Unscaled outputs kept for returning to a setting.
const RENDERS: usize = 4;

/// What the EQ is designed from, besides the calibration factor.
#[derive(Clone)]
struct Design {
    prep: Rc<Prepared>,
    adj_db: Option<Rc<Vec<f64>>>,
    ctf_db: Option<Rc<Vec<f64>>>,
    /// Those of `eq_design`, the factor replaced by 0.
    params: [f64; 7],
}

impl PartialEq for Design {
    fn eq(&self, other: &Self) -> bool {
        Rc::ptr_eq(&self.prep, &other.prep)
            && self.params == other.params
            && self.adj_db == other.adj_db
            && self.ctf_db == other.ctf_db
    }
}

/// Everything the unscaled outputs depend on.
#[derive(Clone)]
struct RenderKey {
    design: Design,
    factor: f64,
    /// Room target, driver ear, roll-off, loudness.
    firs: [JsValue; 4],
    legacy: Vec<f64>,
    directions: [[i32; 2]; 2],
    crop: u32,
}

impl PartialEq for RenderKey {
    fn eq(&self, other: &Self) -> bool {
        self.design == other.design
            && self.factor == other.factor
            && self.legacy == other.legacy
            && self.directions == other.directions
            && self.crop == other.crop
            && self.firs.iter().zip(&other.firs).all(|(a, b)| js::same(a, b))
    }
}

/// Four channels before scaling and resampling, and the peak over the grid.
struct Rendered {
    channels: Vec<Float32Array>,
    peak: f64,
}

/// Results that an edit of the EQ, a target or a gain finds again. The
/// calibration filter's log spectrum is linear in the factor and the EQ is a
/// product of FIRs, so only the changed part is redone.
#[derive(Default)]
pub struct Edits {
    /// Inputs of the factor basis in the core.
    basis: Option<Design>,
    /// The factor whose filter is part 0; none if it is something else.
    factor: Option<f64>,
    /// Fitted base filter of the parametric calibration.
    fitted: Option<(Design, f64, Rc<Vec<f32>>)>,
    fitted_loaded: bool,
    /// FIRs in parts 1 to 4, undefined = never set.
    parts: [JsValue; 4],
    /// The product of the parts is in the core.
    combined: bool,
    /// Most recent first.
    renders: Vec<(RenderKey, Rc<Rendered>)>,
}

impl Edits {
    fn rendered(&mut self, key: &RenderKey) -> Option<Rc<Rendered>> {
        let at = self.renders.iter().position(|(k, _)| k == key)?;
        let found = self.renders.remove(at);
        let rendered = found.1.clone();
        self.renders.insert(0, found);
        Some(rendered)
    }

    fn keep(&mut self, key: RenderKey, rendered: Rc<Rendered>) {
        self.renders.truncate(RENDERS - 1);
        self.renders.insert(0, (key, rendered));
    }
}

/// `eq_design`'s first four arguments.
fn put_design(s: &mut crate::core::Scratch, d: &Design, factor: f64) -> Result<[u32; 4], JsValue> {
    let mut params = d.params;
    params[4] = factor;
    let optional = |s: &mut crate::core::Scratch, db: &Option<Rc<Vec<f64>>>| db.as_ref().map_or(Ok(0), |db| s.f64(db));
    Ok([s.f64(&d.prep.avg_db)?, s.f64(&params)?, optional(s, &d.adj_db)?, optional(s, &d.ctf_db)?])
}

/// Put the EQ of `key` into the core, redoing only what differs from the EQ
/// there. `fitted`: the parametric calibration's base filter.
fn load_eq(core: &Core, key: &RenderKey, fitted: Option<&Rc<Vec<f32>>>) -> Result<(), JsValue> {
    let mut held = state::with(|h| std::mem::take(&mut h.edits));
    let mut load = || -> Result<(), JsValue> {
        let mut s = core.scratch();
        if let Some(base) = fitted {
            if !held.fitted_loaded {
                core.eq_part(0, s.f32(base)?, base.len() as u32)?;
                (held.fitted_loaded, held.factor, held.combined) = (true, None, false);
            }
        } else {
            if held.basis.as_ref() != Some(&key.design) {
                (held.basis, held.factor) = (None, None);
                let [avg, params, adj, ctf] = put_design(&mut s, &key.design, key.factor)?;
                core.eq_basis(avg, params, adj, ctf)?;
                held.basis = Some(key.design.clone());
            }
            if held.factor != Some(key.factor) {
                core.eq_factor(key.factor)?;
                (held.factor, held.fitted_loaded, held.combined) = (Some(key.factor), false, false);
            }
        }
        for (i, fir) in key.firs.iter().enumerate() {
            if !js::same(&held.parts[i], fir) {
                let (ptr, len) = if js::present(fir) { s.js_f32(fir)? } else { (0, 0) };
                core.eq_part(i as u32 + 1, ptr, len)?;
                held.parts[i] = fir.clone();
                held.combined = false;
            }
        }
        if !held.combined {
            core.eq_combine()?;
            held.combined = true;
        }
        Ok(())
    };
    let done = load();
    if done.is_err() {
        // What the core holds is unknown; the renders do not depend on it.
        held = Edits { renders: std::mem::take(&mut held.renders), ..Edits::default() };
    }
    state::with(|h| h.edits = held);
    done
}

/// Engine direction of (elevation, azimuth): (elevation index, azimuth index).
fn cell_of(elev: f64, az: f64) -> [i32; 2] {
    [((elev + 60.0) / 5.0).trunc() as i32, (az / 5.0).trunc() as i32]
}

/// Channels `[dir][ear]` of `dirs`, unscaled, and their peak.
fn render(core: &Core, dirs: &[[i32; 2]], crop: u32, legacy: &[f64]) -> Result<(f32, Vec<Float32Array>), JsValue> {
    let mut s = core.scratch();
    let dirs_ptr = s.i32(dirs.as_flattened())?;
    let legacy_ptr = s.f64(legacy)?;
    let n = dirs.len() as u32;
    let peak = core.engine_render(dirs_ptr, n, crop, legacy_ptr, legacy.len() as u32, 0)?;
    let out = core.f32(core.engine_out_ptr()?, n * 2 * crop).slice(0, n * 2 * crop);
    Ok((peak, (0..n * 2).map(|c| out.subarray(c * crop, (c + 1) * crop)).collect()))
}

/// The parametric calibration's base filter, fitted in a worker.
async fn fit(core: &Core, key: &RenderKey, job: &Job, workers: &Workers) -> Result<Rc<Vec<f32>>, JsValue> {
    let same = |f: &&(Design, f64, Rc<Vec<f32>>)| f.0 == key.design && f.1 == key.factor;
    if let Some(base) = state::with(|h| h.edits.fitted.as_ref().filter(same).map(|f| f.2.clone())) {
        return Ok(base);
    }
    let inverse = {
        let mut s = core.scratch();
        let inverse = s.alloc(DF_HALF as u32 * 8)?;
        let [avg, params, adj, ctf] = put_design(&mut s, &key.design, key.factor)?;
        core.eq_design(avg, params, adj, ctf, 0, 0, inverse)?;
        core.f64(inverse, DF_HALF as u32).to_vec()
    };
    let base = Rc::new(workers.get()?.parametric_eq(&inverse, job.calib_low_hz, job.calib_high_hz).await?);
    state::with(|h| {
        h.edits.fitted = Some((key.design.clone(), key.factor, base.clone()));
        h.edits.fitted_loaded = false;
    });
    Ok(base)
}

/// Both ears of a speaker times `gain`, at the export rate.
fn export_pair(core: &Core, pair: &[Float32Array], gain: f64, rate: f64) -> Result<[JsValue; 2], JsValue> {
    let len = pair[0].length();
    let plan = grid::resample_plan(core, FS, rate)?;
    if plan.down > plan.up {
        // The engine only resamples upwards.
        let resample = state::hooks()?.resample;
        let mut out = [JsValue::NULL, JsValue::NULL];
        for (out, channel) in out.iter_mut().zip(pair) {
            let mut v = channel.to_vec();
            v.iter_mut().for_each(|x| *x = (*x as f64 * gain) as f32);
            *out = js::call(&resample, &[Float32Array::from(&v[..]).into(), FS.into(), rate.into()])?;
            if !js::present(out) {
                return Err(js::error("ash-core unavailable (export resample)"));
            }
        }
        return Ok(out);
    }
    let frames = round_half_even(len as f64 * rate / FS) as u32;
    let mut s = core.scratch();
    let (l, _) = s.js_f32(&pair[0])?;
    let (r, _) = s.js_f32(&pair[1])?;
    let taps = s.f32(&plan.taps)?;
    let out = s.alloc(8 * frames)?;
    core.engine_export_pair(l, r, len, gain, taps, plan.up, plan.down, out, frames)?;
    Ok([0, 1].map(|ear| core.f32(out + 4 * frames * ear, frames).slice(0, frames).into()))
}

/// One generation: the four output channels, their scale and peak, and the
/// captured surround pairs if asked for.
pub async fn synthesize(job: JsValue) -> Result<JsValue, JsValue> {
    let _turn = js::turn(&TAIL).await;
    let job = Job::new(&job)?;
    let workers = Workers::new(None);
    let core = state::core()?;
    state::with(|h| h.restore_grid());
    let hooks = state::hooks()?;
    let gpu = gpu::ready();
    gpu::start(); // for the next one, after a release
    job.say(8.0, "Stage 1/6: Building HRIR grid dataset (25x72)... ").await?;

    let process = process_elevs(job.spatial_res);
    let (post_elevs, post_azims) = post_grid(job.spatial_res);
    // A speaker outside the post grid exports as silence (upstream apply_eq).
    let export_dir = |elev: f64, az: f64| {
        let [ei, ai] = cell_of(elev, az);
        let heard = post_elevs.iter().any(|&e| e as f64 == elev) && post_azims.contains(&(ai as u32 * 5));
        [if heard { ei } else { -1 }, ai]
    };
    let directions = [export_dir(job.fl.elev, job.fl.az), export_dir(job.fr.elev, job.fr.az)];
    // Crop length from the post-LF LL sample (upstream order).
    let crop_for = |crop_index: u32| {
        let by_rt60 = match job.meas_rt60_ms {
            ms if ms <= 0.0 => 512,
            ms if ms <= 400.0 => 33075,
            ms if ms <= 1250.0 => 64500,
            ms if ms <= 1500.0 => 99225,
            _ => 127890,
        };
        let out_max = by_rt60.min(job.n_fft.max(4000));
        let crop = if crop_index < 2000 || crop_index > out_max { out_max } else { crop_index };
        crop.min(job.max_out_len)
    };
    // On a fresh build the pool is already running and convolves the four
    // outputs while the page searches the post grid. The channels before the EQ
    // go out as soon as the engine has them.
    let mut outputs_sent = false;
    let send_outputs = |crop: u32, sent: &mut bool| -> Result<(), JsValue> {
        let Some(session) = workers.peek() else { return Ok(()) };
        if *sent || session.len() < 4 || !job.legacy.is_empty() || crop < 16384 || directions.iter().any(|d| d[0] < 0) {
            return Ok(());
        }
        *sent = true;
        for c in 0..4 {
            let [ei, ai] = directions[c >> 1];
            core.engine_render_input(ei, ai, (c & 1) as i32, crop)?;
            let channel = core.f32(core.engine_out_ptr()?, crop).slice(0, crop);
            session.render_input(c, channel);
        }
        Ok(())
    };

    // Everything up to the DF average depends only on these inputs; when none
    // changed since the last generation, only the EQ design, peak and export
    // below run again.
    let sectors = js::flag(&job.room, "sectors");
    let parametric = job.calib_method.contains("Parametric");
    let sub_settings = job.use_sub.then_some((job.lf_xover, job.order_crossover, job.fb));
    let speakers = (!sectors).then_some((job.fl.az, job.fr.az));
    let key = format!(
        "{}|{}|{}|{:?}|{}|{}|{}|{}|{speakers:?}|{sub_settings:?}|{}|{}|{parametric}",
        job.grid.key(),
        job.grid_scale,
        job.force_sym,
        job.n_fft,
        job.meas_rt60_ms > 0.0,
        job.fade_start_ms,
        job.er_delay,
        job.grid.supp_zero_phase,
        job.spatial_res,
        job.tail_crop_db,
    );
    let refs = [job.sofa.clone(), job.room.clone(), job.sub_rows.clone()];
    let cached = state::with(|h| h.prepared.clone())
        .filter(|p| p.key == key && p.refs.iter().zip(&refs).all(|(a, b)| js::same(a, b)));
    let prep = match cached {
        Some(prep) => prep,
        None => {
            state::with(|h| h.prepared = None);
            let lf_order = if job.fb { (job.order_crossover / 2).max(1) } else { job.order_crossover };
            // Alignment low-pass, sub low-pass, room high-pass.
            let sos = if job.use_sub {
                [
                    core.butterworth(job.lf_xover, FS, (job.order_crossover / 2).max(1) as i32, false)?,
                    core.butterworth(job.lf_xover, FS, lf_order as i32, false)?,
                    core.butterworth(job.lf_xover, FS, lf_order as i32, true)?,
                ]
            } else {
                Default::default()
            };
            let hp = job.use_sub.then(|| Hp { sos: sos[2].clone(), fb: job.fb });

            // Room and HRIR grid are independent, so they overlap.
            let fade_key = format!("{}|{}|{FS}", job.n_fft, job.fade_start_ms);
            let fade = state::with(|h| h.fade.as_ref().filter(|(k, _)| *k == fade_key).map(|(_, w)| w.clone()));
            let fade = fade.unwrap_or_else(|| {
                let window = Rc::new(room::fade_window(job.n_fft, job.fade_start_ms, FS));
                state::with(|h| h.fade = Some((fade_key.clone(), window.clone())));
                window
            });
            let room = if job.meas_rt60_ms > 0.0 { job.room.clone() } else { JsValue::NULL };
            let params = RoomParams {
                n_fft: job.n_fft,
                fade_start_ms: job.fade_start_ms,
                fade: fade.clone(),
                er_delay: job.er_delay,
                fl_az: job.fl.az,
                fr_az: job.fr.az,
            };
            let elevs: Vec<u32> = process.iter().map(|&e| ((e + 60) / 5) as u32).collect();
            let elev_mask = elevs.iter().fold(0u32, |m, &ei| m | 1 << ei);
            let mirror = match job.force_sym.as_str() {
                "Mirror Left" => 1,
                "Mirror Right" => 2,
                _ => 0,
            };
            // On full grids the GPU can filter the cells for calibration while
            // WASM prepares the same directions for render and peak. The
            // parametric optimizer keeps its original input trajectory.
            let gpu_cells = gpu && !parametric && job.use_sub && job.fb && sos[2].len() == 10 && mirror == 0 && elevs.len() == ELEVS as usize;
            let cells_key = || {
                let revision = state::with(|h| h.grid_revision);
                format!("{revision}|{:?}|{}|{elevs:?}|{gpu_cells}", hp.as_ref().map(|h| (&h.sos, h.fb)), job.force_sym)
            };
            let full: Option<&dyn Fn() -> String> = (elevs.len() == ELEVS as usize).then_some(&cells_key);
            build_shared(&core, &job, &room, &params, hp.as_ref(), mirror != 0, gpu, full, &workers).await?;
            let report = Report { f: job.progress.clone(), offset: 8.0, scale: 16.0 };
            let (room_held, built) = join(
                room::stage(&room, &params, hp.as_ref(), gpu, &workers),
                grid::grid(&job.sofa, &job.grid, Some(&report), &workers),
            )
            .await;
            let (built, room_held) = (built?, room_held?);
            if !js::same(&state::with(|h| h.held_grid.clone()), &built.flat) {
                let ptr = core.engine_grid_ptr()?; // may grow the memory
                core.f32(ptr, built.flat.length()).set(&built.flat, 0);
                state::set_held_grid(built.flat.clone().into());
            }

            // LF level alignment, LF-extension (sub) integration, filtered
            // cells and crop index. Upstream always uses the elev0/az30 LL
            // sample for them, regardless of the exported positions.
            job.say(34.0, "Stage 4/6: Integrating HRIRs and reverberation...").await?;
            let (avg_mag_b, mut crop_index) = {
                let n = job.n_fft;
                let sub_ptr = if job.use_sub {
                    let rows = job.sub_rows.clone();
                    let (first, second) = (js::at(&rows, 0), js::at(&rows, 1));
                    let avail = 65536.min(js::len(&first)).min(n); // upstream CN.N_FFT fill quirk
                    let subarray = |row: &JsValue| js::method(row, "subarray", &[0.into(), avail.into()]);
                    let (first, second) = (subarray(&first)?, subarray(&second)?);
                    state::with(|h| {
                        h.keep(&core, "sub", vec![rows.clone(), n.into()], 8 * n, |ptr| {
                            let sub = core.f32(ptr, 2 * n);
                            sub.set(&first, 0);
                            sub.set(&second, n);
                        })
                    })?
                } else {
                    0
                };
                let fade_ptr = state::with(|h| {
                    h.keep(&core, "fade", vec![fade_key.as_str().into()], 8 * n, |ptr| core.f64(ptr, n).copy_from(&fade))
                })?;
                let mut s = core.scratch();
                let sos_ptr = s.f64(&sos.concat())?;
                let out = s.alloc(16)?;
                let sections = |i: usize| sos[i].len() as u32 / 5;
                core.engine_prepare(
                    job.grid_scale,
                    mirror,
                    sub_ptr,
                    fade_ptr,
                    sos_ptr,
                    sections(0),
                    sections(1),
                    sections(2),
                    job.fb as i32,
                    job.lf_xover,
                    job.tail_crop_db,
                    if gpu_cells { 0 } else { elev_mask },
                    out,
                    gpu as i32,
                )?;
                let out = core.f64(out, 2).to_vec();
                (out[0], out[1] as u32)
            };

            // Integrated DF calibration over the exact process grid, on WebGPU
            // when available, otherwise in the ash-core workers.
            job.say(58.0, "Stage 5/6: Integrated DF calibration (648-dir grid)...").await?;
            let mut avg_db = None;
            if gpu {
                // The engine's base and crop index follow while the GPU works.
                let mut pending = true;
                let mut finish_base = || -> Result<(), JsValue> {
                    if !pending {
                        return Ok(());
                    }
                    if gpu_cells {
                        core.engine_filter_cells(elev_mask)?;
                    }
                    crop_index = core.engine_finish_base(avg_mag_b, job.tail_crop_db)?;
                    pending = false;
                    send_outputs(crop_for(crop_index), &mut outputs_sent)
                };
                let calibration = gpu::Calibration {
                    core: &core,
                    raw_grid: gpu_cells.then(|| built.flat.clone()),
                    elevs: &elevs,
                    hp: hp.as_ref(),
                    cells_key: cells_key(),
                    room: room_held.clone(),
                    has_sub: job.use_sub,
                    room_gain: room_held.gain / if avg_mag_b > 0.0 { avg_mag_b } else { 1.0 },
                    n_fft: job.n_fft,
                };
                match gpu::calibrate(calibration, &mut finish_base).await {
                    Ok(avg) => avg_db = Some(avg),
                    Err(e) => js::log_warn(&format!("WebGPU calibration failed, using WASM: {}", js::message(&e))),
                }
                finish_base()?;
            }
            let avg_db = match avg_db {
                Some(avg) => avg,
                None => workers.get()?.df_calib_mean(&core, &elevs, &room_held, hp.as_ref(), job.n_fft).await?,
            };
            let prep = Rc::new(Prepared { key, refs, ctf: built.ctf, avg_mag_b, crop_index, avg_db });
            state::with(|h| h.prepared = Some(prep.clone()));
            prep
        }
    };
    let crop = crop_for(prep.crop_index);
    send_outputs(crop, &mut outputs_sent)?;

    // EQ FIR: DF average -> level ends -> 1/12- and 1/N-octave smoothing ->
    // inverse -> minimum phase -> target/ear/loudness FIRs.
    let firs = js::settle(job.eq_firs.clone()).await?;
    let [room_target, pinna, lf_comp, elf] = [0, 1, 2, 3].map(|i| js::at(&firs, i));
    if !js::present(&pinna) || !js::present(&elf) {
        return Err(js::error("ASH EQ dataset missing (driver-ear/loudness FIR) — generation aborted (fail-closed)."));
    }
    // HRIR CTF reversal modes (upstream hrtf_df_cal_mode).
    let ctf_db = match (&prep.ctf, job.df_mode.as_str()) {
        (Some(ctf), "Retain Diffuse-field") => ctf.db(&core, CtfKind::Plain)?,
        (Some(ctf), "Retain and level spectrum ends") => ctf.db(&core, CtfKind::Leveled)?,
        _ => None,
    };
    if ctf_db.is_none() && job.df_mode.starts_with("Retain") && !job.early {
        let warning = "CTF retain mode needs a SOFA-built HRIR dataset (precompiled NPY has no CTF); using Enable Calibration.";
        js::call(&hooks.warn, &[warning.into()])?;
    }
    let adj_db = match &prep.ctf {
        Some(ctf) => ctf.db(&core, CtfKind::Adj)?,
        None => None,
    };
    let mode = if parametric {
        2.0
    } else if job.calib_method.contains("Simple") {
        1.0
    } else {
        0.0
    };
    let factor = job.calib_factor.max(0.05);
    let part = |fir: JsValue| if js::present(&fir) && js::len(&fir) > 1 { fir } else { JsValue::NULL };
    let key = RenderKey {
        design: Design {
            prep: prep.clone(),
            adj_db,
            ctf_db,
            params: [job.calib_low_hz, job.calib_high_hz, FS, job.calib_smooth_n, 0.0, job.fir_len, mode],
        },
        factor,
        firs: [room_target, pinna, lf_comp, elf].map(part),
        legacy: job.legacy.clone(),
        directions,
        crop,
    };
    // A fresh build has its channels with the workers already.
    let known = if outputs_sent { None } else { state::with(|h| h.edits.rendered(&key)) };
    // The EQ stays in the core for a capture, which renders more directions.
    if known.is_none() || job.capture.is_some() {
        let fitted = if parametric { Some(fit(&core, &key, &job, &workers).await?) } else { None };
        load_eq(&core, &key, fitted.as_ref())?;
    }

    // EQ on the exported directions (upstream: convolve the crop-length slice),
    // then max_amp over the exact post-process grid.
    job.say(84.0, "Stage 6/6: Applying EQ chain & export scaling...").await?;
    let grid_peak = |floor: f32| -> Result<f64, JsValue> {
        let n = (post_elevs.len() * post_azims.len()) as u32;
        let dirs: Vec<i32> = post_elevs
            .iter()
            .flat_map(|&e| post_azims.iter().flat_map(move |&a| cell_of(e as f64, a as f64)))
            .collect();
        let dirs_ptr = state::with(|h| {
            h.keep(&core, "peakDirs", vec![job.spatial_res.into()], 8 * n, |ptr| core.i32(ptr, 2 * n).copy_from(&dirs))
        })?;
        let mut s = core.scratch();
        let legacy_ptr = s.f64(&job.legacy)?;
        Ok(core.engine_peak(dirs_ptr, n, crop, legacy_ptr, job.legacy.len() as u32, floor)? as f64)
    };
    let rendered = match known {
        Some(rendered) => rendered,
        None => {
            let rendered = if outputs_sent {
                let session = workers.get()?;
                // Only the FIR is cloned, not the memory backing its view.
                let eq_len = core.eq_len()?;
                let eq = core.f32(core.eq_ptr()?, eq_len).slice(0, eq_len);
                let calls: Array = (0..4).map(|c| session.render_channel(c, &eq)).collect();
                let calls = JsFuture::from(Promise::all(&calls));
                let mut peak = grid_peak(0.0)?;
                let replay_floor = core.engine_replay_floor()?;
                let replies: Array = calls.await?.unchecked_into();
                let channels: Vec<_> = replies.iter().map(|r| js::f32_array(js::get(&r, "channel"))).collect();
                let loudest = channels.iter().flat_map(Float32Array::to_vec).fold(0.0f32, |m, v| m.max(v.abs()));
                if f64::from(loudest) > replay_floor {
                    // The search would have gone another way from this floor.
                    peak = grid_peak(loudest)?;
                }
                Rendered { channels, peak }
            } else {
                let (floor, channels) = render(&core, &directions, crop, &job.legacy)?;
                Rendered { channels, peak: grid_peak(floor)? }
            };
            let rendered = Rc::new(rendered);
            state::with(|h| h.edits.keep(key, rendered.clone()));
            rendered
        }
    };
    if job.early {
        return Ok(JsValue::NULL);
    }
    let peak = if rendered.peak > 0.0 { rendered.peak } else { 1e-12 };

    // Export scaling (upstream brir_export), float32, resampled to the export
    // rate. Per-speaker gains apply after max_amp, as upstream.
    let db2mag = |db: f64| Math::pow(10.0, db / 20.0);
    let scale = db2mag((10.0 - job.direct_gain_db) * -0.5) / peak;
    let exported = |pair: &[Float32Array], gain: f64| -> Result<[JsValue; 2], JsValue> { export_pair(&core, pair, gain, job.export_fs) };
    let mut outputs = Vec::with_capacity(4);
    for (pair, speaker) in rendered.channels.chunks(2).zip([job.fl, job.fr]) {
        outputs.extend(exported(pair, scale * db2mag(speaker.gain_db))?);
    }
    let captured = match &job.capture {
        Some(dirs) => {
            let render_dirs: Vec<[i32; 2]> = dirs.iter().map(|&(az, elev)| export_dir(elev, az)).collect();
            let (_, channels) = render(&core, &render_dirs, crop, &job.legacy)?;
            let gains = &job.capture_gains_db;
            let pairs = (0..dirs.len())
                .map(|i| {
                    let db = js::at(gains, i as u32).as_f64().filter(|v| v.is_finite()).unwrap_or(0.0);
                    let gain = scale * if js::present(gains) { db2mag(db) } else { 1.0 };
                    Ok(js::array(exported(&channels[2 * i..2 * i + 2], gain)?).into())
                })
                .collect::<Result<Vec<JsValue>, JsValue>>()?;
            let taps = pairs.first().map_or(0, |p| js::len(&js::at(p, 0)));
            js::object(&[
                ("fs", job.export_fs.into()),
                ("taps", taps.into()),
                ("pairs", js::array(pairs).into()),
                ("exportScale", scale.into()),
                ("peakGlobal", peak.into()),
                ("cropSamples", crop.into()),
            ])
            .into()
        }
        None => JsValue::NULL,
    };
    Ok(js::object(&[
        ("channels", js::array(outputs).into()),
        ("exportScale", scale.into()),
        ("peakGlobal", peak.into()),
        ("avgMagB", prep.avg_mag_b.into()),
        ("cropSamples", crop.into()),
        ("capture", captured),
    ])
    .into())
}

/// A copy of the grid of `sofa` (for the surround HRTF stage), built by up to
/// `opts.maxWorkers` workers.
pub async fn grid_flat(sofa: JsValue, opts: JsValue) -> Result<JsValue, JsValue> {
    state::with(|h| h.restore_grid());
    let max = js::num(&opts, "maxWorkers");
    let workers = Workers::new(max.is_finite().then_some(max as u32));
    let report = js::get(&opts, "onProgress").dyn_into::<Function>().ok().map(|f| Report { f, offset: 0.0, scale: 1.0 });
    let built = grid::grid(&sofa, &GridOpts::from_js(&opts), report.as_ref(), &workers).await?;
    Ok(Float32Array::new(&built.flat).into())
}

#[cfg(test)]
mod tests {
    use super::{post_grid, process_elevs, round_half_even};

    /// Sizes of ash-toolset.js `ashProcessElevs` and `ashPostGrid`.
    #[test]
    fn direction_grids_match_the_toolset() {
        assert_eq!(process_elevs(0).len(), 9);
        assert_eq!(process_elevs(2).len(), 25);
        let (elevs, azims) = post_grid(0);
        assert_eq!((elevs.len(), azims.len()), (5, 34));
        assert_eq!(post_grid(1).0.len(), 11);
        assert_eq!(post_grid(2).1.len(), 72);
        assert!(azims.windows(2).all(|w| w[0] < w[1]));
    }

    #[test]
    fn halves_round_to_even() {
        for (x, want) in [(0.5, 0.0), (1.5, 2.0), (2.5, 2.0), (-0.5, -0.0), (-1.5, -2.0), (2.6, 3.0), (-2.4, -2.0)] {
            assert_eq!(round_half_even(x), want, "{x}");
        }
    }
}
