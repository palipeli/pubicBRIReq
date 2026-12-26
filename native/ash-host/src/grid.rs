//! The HRIR grid [25 elevations][72 azimuths][2][256] from a listener dataset:
//! peak-aligned measurements, and for raw SOFA data the diffuse-field EQ, LF
//! suppression and the dataset's common-transfer-function curves.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use js_sys::{Array, Float32Array, Int32Array, Math};
use wasm_bindgen::prelude::*;

use crate::core::Core;
use crate::gpu;
use crate::js;
use crate::pool::{Plan, Session, Workers};
use crate::state;
use crate::synth::{round_half_even, AZIMS, DF_HALF, ELEVS, HRIR};

const DIRS: u32 = ELEVS * AZIMS;
const PAIR: u32 = 2 * HRIR;
/// Measurements per worker above which WebGPU averages their spectra faster.
const GPU_GRID_MIN: f64 = 80.0;
const CTF_REFERENCE: &str = "data/interim/hrir/intrp/hrir_averaged_reference.npy";

pub struct GridOpts {
    /// The direction-correction choice, and what it parses to.
    pub dir_fix_ui: String,
    pub dir_fix: JsValue,
    pub preprocessed: bool,
    pub lf_suppression: bool,
    pub supp_cutoff_hz: f64,
    pub supp_zero_phase: bool,
}

impl GridOpts {
    pub fn from_js(o: &JsValue) -> GridOpts {
        GridOpts {
            dir_fix_ui: js::text(o, "dirFixUi"),
            dir_fix: js::get(o, "dirFix"),
            preprocessed: js::flag(o, "preprocessed"),
            lf_suppression: js::flag(o, "lfSuppression"),
            supp_cutoff_hz: js::num(o, "suppCutoffHz"),
            supp_zero_phase: js::flag(o, "suppZeroPhase"),
        }
    }

    pub fn key(&self) -> String {
        let lf = self.lf_suppression.then_some((self.supp_cutoff_hz, self.supp_zero_phase));
        format!("{}|{}|{lf:?}", self.dir_fix_ui, self.preprocessed)
    }

    /// [kind, azimuth offset, elevation offset] of ash-core `nearest_grid`.
    fn fix_kind(&self) -> (i32, f32, f32) {
        if let Some(name) = self.dir_fix.as_string() {
            let kind = match name.as_str() {
                "flip_azimuth" => 1,
                "front_back" => 2,
                "left_start" => 3,
                "right_start" => 4,
                "invert_elevation" => 5,
                "back_cw_start" => 6,
                _ => 0,
            };
            return (kind, 0.0, 0.0);
        }
        if !js::present(&self.dir_fix) {
            return (0, 0.0, 0.0);
        }
        let offset = |k: &str| {
            let v = js::num(&self.dir_fix, k);
            if v.is_finite() {
                v as f32
            } else {
                0.0
            }
        };
        match js::text(&self.dir_fix, "kind").as_str() {
            "offset" => (7, offset("az"), 0.0),
            "elevation_offset" => (8, 0.0, offset("el")),
            _ => (0, 0.0, 0.0),
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub enum CtfKind {
    Plain,
    Leveled,
    Adj,
}

/// Common transfer function of a SOFA-built dataset, as magnitudes (plain,
/// leveled) or dB (adj, only for sparse datasets).
pub struct Ctf {
    plain: Vec<f64>,
    leveled: Vec<f64>,
    adj: Option<Vec<f64>>,
    db: RefCell<HashMap<CtfKind, Rc<Vec<f64>>>>,
}

impl Ctf {
    /// The minimum-phase dB curve of one kind, computed once.
    pub fn db(&self, core: &Core, kind: CtfKind) -> Result<Option<Rc<Vec<f64>>>, JsValue> {
        let curve = match kind {
            CtfKind::Plain => Some(&self.plain),
            CtfKind::Leveled => Some(&self.leveled),
            CtfKind::Adj => self.adj.as_ref(),
        };
        let Some(curve) = curve else { return Ok(None) };
        if let Some(db) = self.db.borrow().get(&kind) {
            return Ok(Some(db.clone()));
        }
        let mut s = core.scratch();
        let input = s.f64(curve)?;
        let out = s.alloc(DF_HALF as u32 * 8)?;
        let fraction = if kind == CtfKind::Plain { 6.0 } else { 0.0 };
        let len = if kind == CtfKind::Adj { 1024 } else { 4096 };
        core.min_phase_db(input, fraction, len, out)?;
        let db = Rc::new(core.f64(out, DF_HALF as u32).to_vec());
        self.db.borrow_mut().insert(kind, db.clone());
        Ok(Some(db))
    }
}

/// A built grid. `flat` is read-only: it may be a view of the engine's own.
#[derive(Clone)]
pub struct Built {
    pub flat: Float32Array,
    pub ctf: Option<Rc<Ctf>>,
}

pub struct GridCache {
    pub src: JsValue,
    pub key: String,
    pub built: Built,
}

/// Progress callback `f(offset + fraction * scale, label)`.
pub struct Report {
    pub f: js_sys::Function,
    pub offset: f64,
    pub scale: f64,
}

impl Report {
    pub async fn say(report: Option<&Report>, fraction: f64, label: &str) -> Result<(), JsValue> {
        if let Some(r) = report {
            let at = r.offset + fraction * r.scale;
            js::settle(js::call(&r.f, &[at.into(), label.into()])?).await?;
        }
        Ok(())
    }
}

/// The grid of `sofa`, from the cache or built by the workers.
pub async fn grid(sofa: &JsValue, opts: &GridOpts, report: Option<&Report>, workers: &Workers) -> Result<Built, JsValue> {
    let key = opts.key();
    let cached = state::with(|h| {
        h.grid_cache.as_ref().filter(|c| js::same(&c.src, sofa) && c.key == key).map(|c| c.built.clone())
    });
    if let Some(built) = cached {
        return Ok(built);
    }
    // Released listener IRs reload on demand from the parsed cache; a reload
    // that had to fetch again returns the newly loaded listener instead.
    let mut loaded = sofa.clone();
    if !js::present(&js::get(sofa, "irFlat")) {
        let hooks = state::hooks()?;
        let got = js::settle(js::call(&hooks.ensure_sofa_ir, std::slice::from_ref(sofa))?).await?;
        if !js::present(&js::get(sofa, "irFlat")) && js::present(&got) {
            loaded = got;
        }
    }
    if !js::present(&js::get(&loaded, "irFlat")) {
        return Err(js::error("listener IR unavailable (released and reload failed)"));
    }
    let session = workers.get()?;
    let built = build(&loaded, opts, report, &session).await?;
    state::with(|h| h.grid_cache = Some(GridCache { src: sofa.clone(), key, built: built.clone() }));
    Ok(built)
}

/// Precompiled grid whose measurements already are in elevation/azimuth order.
pub fn is_standard(sofa: &JsValue, opts: &GridOpts) -> bool {
    if !opts.preprocessed
        || opts.fix_kind().0 != 0
        || !js::get(sofa, "irFlat").is_instance_of::<Float32Array>()
        || js::num(sofa, "nMeasurements") != DIRS as f64
    {
        return false;
    }
    let p = js::f64_vec(&js::get(sofa, "sourcePositions"));
    (0..DIRS as usize).all(|i| {
        let (e, a) = (i / AZIMS as usize, i % AZIMS as usize);
        p.get(3 * i) == Some(&(a as f64 * 5.0)) && p.get(3 * i + 1) == Some(&(e as f64 * 5.0 - 60.0))
    })
}

/// Kaiser polyphase taps for `src_fs` -> `dst_fs`, as ash-toolset.js.
fn resample_plan(core: &Core, src_fs: f64, dst_fs: f64) -> Result<Plan, JsValue> {
    fn gcd(a: u32, b: u32) -> u32 {
        if b == 0 {
            a
        } else {
            gcd(b, a % b)
        }
    }
    let (up, down) = (Math::round(dst_fs) as u32, Math::round(src_fs) as u32);
    let g = gcd(up, down).max(1);
    let (up, down) = (up / g, down / g);
    if up == 1 && down == 1 {
        return Ok(Plan { up, down, half_len: 0, taps: Rc::default() });
    }
    let max_rate = up.max(down);
    let half_len = 10 * max_rate;
    let taps = match state::with(|h| h.taps.get(&(up, down)).cloned()) {
        Some(taps) => taps,
        None => {
            let n = 2 * half_len + 1;
            let mut s = core.scratch();
            let ptr = s.alloc(n * 8)?;
            if core.kaiser_lowpass(n, 1.0 / max_rate as f64, 5.0, ptr)? == 0 {
                return Err(js::error("ash-core unavailable (grid filters)"));
            }
            let taps: Rc<Vec<f32>> =
                Rc::new(core.f64(ptr, n).to_vec().into_iter().map(|h| (h * up as f64) as f32).collect());
            state::with(|h| h.taps.insert((up, down), taps.clone()));
            taps
        }
    };
    Ok(Plan { up, down, half_len, taps })
}

fn smooth(core: &Core, mag: &[f64], fraction: f64) -> Result<Vec<f64>, JsValue> {
    let n = mag.len() as u32;
    let mut s = core.scratch();
    let input = s.f64(mag)?;
    let out = s.alloc(n * 4)?;
    core.smooth_gaussian_octave(input, n, fraction, out)?;
    Ok(core.f32(out, n).to_vec().into_iter().map(f64::from).collect())
}

/// The measurements `[n][2][256]` as the workers' replies, one view per pair.
fn pairs_of(replies: &Array) -> Vec<Float32Array> {
    replies
        .iter()
        .flat_map(|r| {
            let pairs = js::f32_array(js::get(&r, "pairs"));
            (0..pairs.length() / PAIR).map(move |i| pairs.subarray(i * PAIR, (i + 1) * PAIR))
        })
        .collect()
}

async fn build(sofa: &JsValue, opts: &GridOpts, report: Option<&Report>, session: &Session) -> Result<Built, JsValue> {
    let core = state::core()?;
    Report::say(report, 0.0, "Stage 1/6: Building HRIR grid (nearest-direction mapping)...").await?;
    let positions = js::f64_vec(&js::get(sofa, "sourcePositions"));
    let measurements = js::num(sofa, "nMeasurements") as u32;
    let n_recv = js::num(sofa, "nReceivers") as u32;
    let ir_len = js::num(sofa, "irLen") as u32;
    let fs = js::num(sofa, "fs");
    let lp = core.butterworth(10000.0, 44100.0, 8, false)?;
    let plan = if fs != 44100.0 {
        resample_plan(&core, fs, 44100.0)?
    } else {
        Plan { up: 1, down: 1, half_len: 0, taps: Rc::default() }
    };
    let mut keep = HRIR.min(ir_len);
    if fs != 44100.0 {
        keep = round_half_even(keep as f64 * 44100.0 / fs) as u32;
    }
    let ir = js::get(sofa, "irFlat");
    let per = n_recv * ir_len;
    let measurement = |m: u32| js::method(&ir, "subarray", &[(m * per).into(), ((m + 1) * per).into()]);
    let workers = session.len() as u32;

    if is_standard(sofa, opts) {
        let calls = Array::new();
        for wi in 0..workers {
            let (from, to) = (wi * DIRS / workers, (wi + 1) * DIRS / workers);
            let shard = Float32Array::new_with_length((to - from) * per);
            shard.set(&js::method(&ir, "subarray", &[(from * per).into(), (to * per).into()])?, 0);
            calls.push(&session.grid_pairs(wi as usize, shard, n_recv, ir_len, keep, &lp, &plan, None));
        }
        let replies: Array = wasm_bindgen_futures::JsFuture::from(js_sys::Promise::all(&calls)).await?.unchecked_into();
        let flat = Float32Array::new_with_length(DIRS * PAIR);
        for (wi, reply) in replies.iter().enumerate() {
            flat.set(&js::get(&reply, "pairs"), wi as u32 * DIRS / workers * PAIR);
        }
        return Ok(Built { flat, ctf: None });
    }

    // Many grid directions can share a measurement: process each distinct one
    // once and put the grid together afterwards.
    let (kind, az_offset, el_offset) = opts.fix_kind();
    let nearest = {
        let mut s = core.scratch();
        let pos = s.f32(&positions.iter().map(|&v| v as f32).collect::<Vec<_>>())?;
        let out = s.alloc(DIRS * 4)?;
        core.nearest_grid(pos, measurements, kind, az_offset, el_offset, out)?;
        core.i32(out, DIRS).to_vec()
    };
    let mut slot = vec![0u32; measurements as usize];
    let mut used: Vec<u32> = Vec::new();
    let mut weight: Vec<i32> = Vec::new();
    for &m in &nearest {
        let m = m as usize;
        if used.get(slot[m] as usize) != Some(&(m as u32)) {
            slot[m] = used.len() as u32;
            used.push(m as u32);
            weight.push(0);
        }
        weight[slot[m] as usize] += 1;
    }
    let n = used.len() as u32;
    let shards: Vec<(u32, u32, u32)> = (0..workers)
        .map(|wi| (wi, wi * n / workers, (wi + 1) * n / workers))
        .filter(|&(_, from, to)| to > from)
        .collect();
    // Aligned measurements of each shard, or their weighted dB sums; either
    // way they stay in the workers for the EQ.
    let load = |sums: bool| -> Result<js_sys::Promise, JsValue> {
        let calls = Array::new();
        for &(wi, from, to) in &shards {
            let shard = Float32Array::new_with_length((to - from) * per);
            for i in from..to {
                shard.set(&measurement(used[i as usize])?, (i - from) * per);
            }
            let weight = sums.then(|| Int32Array::from(&weight[from as usize..to as usize]));
            calls.push(&session.grid_pairs(wi as usize, shard, n_recv, ir_len, keep, &lp, &plan, weight));
        }
        Ok(js_sys::Promise::all(&calls))
    };
    let assemble = |replies: Array| {
        let pairs = pairs_of(&replies);
        let flat = Float32Array::new_with_length(DIRS * PAIR);
        for (i, &m) in nearest.iter().enumerate() {
            flat.set(&pairs[slot[m as usize] as usize], i as u32 * PAIR);
        }
        flat
    };
    if opts.preprocessed {
        let replies: Array = wasm_bindgen_futures::JsFuture::from(load(false)?).await?.unchecked_into();
        return Ok(Built { flat: assemble(replies), ctf: None });
    }

    Report::say(report, 0.55, "Stage 2/6: HRIR diffuse-field EQ (raw SOFA workflow)...").await?;
    // WebGPU averages the spectra faster once each worker has enough of them.
    let mut avg = None;
    if gpu::ready() && n as f64 / workers as f64 > GPU_GRID_MIN {
        let replies: Array = wasm_bindgen_futures::JsFuture::from(load(false)?).await?.unchecked_into();
        match gpu::average_grid(&assemble(replies)).await {
            Ok(db) => avg = Some(db),
            Err(e) => js::log_warn(&format!("WebGPU grid average failed, using WASM: {}", js::message(&e))),
        }
    }
    let avg = match avg {
        Some(avg) => avg,
        None => {
            let replies: Array = wasm_bindgen_futures::JsFuture::from(load(true)?).await?.unchecked_into();
            let mut avg = vec![0.0f64; DF_HALF];
            for reply in replies.iter() {
                let sum = js::f32_array(js::get(&reply, "sumDb")).to_vec();
                avg.iter_mut().zip(sum).for_each(|(a, v)| *a += v as f64);
            }
            avg.iter_mut().for_each(|a| *a /= (DIRS * 2) as f64);
            avg
        }
    };

    // Sparse or single-elevation datasets need the CTF adjustment.
    let rounded = rounded_directions(&used, &positions);
    let unique: HashSet<i64> = rounded.iter().map(|&(az, el)| az as i64 * 1000 + el as i64).collect();
    let elevations: HashSet<i64> = (0..measurements as usize)
        .map(|m| Math::round(positions.get(3 * m + 1).copied().filter(|v| v.is_finite()).unwrap_or(0.0) * 1000.0) as i64)
        .collect();
    let adj = if unique.len() < 16 || elevations.len() == 1 {
        Report::say(report, 0.78, "Stage 2/6: Sparse-direction CTF adjustment filter...").await?;
        Some(adjust_ctf(&core, &rounded, report, session).await?)
    } else {
        None
    };
    let (fir, plain, leveled) = {
        let mut s = core.scratch();
        let avg_ptr = s.f64(&avg)?;
        let adj_ptr = match &adj {
            Some(adj) => s.f64(adj)?,
            None => 0,
        };
        let fir = s.alloc(HRIR * 4)?;
        let curves = s.alloc(2 * DF_HALF as u32 * 8)?;
        core.grid_eq(avg_ptr, adj_ptr, fir, curves)?;
        (
            core.f32(fir, HRIR).to_vec(),
            core.f64(curves, DF_HALF as u32).to_vec(),
            core.f64(curves + DF_HALF as u32 * 8, DF_HALF as u32).to_vec(),
        )
    };
    let sos = if opts.lf_suppression && opts.supp_cutoff_hz >= 8.0 {
        let order = if opts.supp_zero_phase { 4 } else { 9 };
        core.butterworth(opts.supp_cutoff_hz, 44100.0, order, true)?
    } else {
        Vec::new()
    };
    let calls = Array::new();
    for &(wi, _, _) in &shards {
        calls.push(&session.grid_finish(wi as usize, &fir, &sos, opts.supp_zero_phase));
    }
    let replies: Array = wasm_bindgen_futures::JsFuture::from(js_sys::Promise::all(&calls)).await?.unchecked_into();
    let adj = adj.map(|adj| adj.iter().map(|&v| 20.0 * Math::log10(v.max(1e-12))).collect());
    let ctf = Ctf { plain, leveled, adj, db: RefCell::default() };
    Ok(Built { flat: assemble(replies), ctf: Some(Rc::new(ctf)) })
}

/// The measured directions rounded to the 5-degree grid.
fn rounded_directions(used: &[u32], positions: &[f64]) -> Vec<(i32, i32)> {
    let at = |i: usize| positions.get(i).copied().filter(|v| v.is_finite()).unwrap_or(0.0);
    used.iter()
        .map(|&m| {
            let (az, el) = (at(3 * m as usize), at(3 * m as usize + 1));
            let az = (5.0 * round_half_even(az / 5.0)).rem_euclid(360.0);
            let el = 5.0 * round_half_even(el / 5.0);
            (az as i32, el as i32)
        })
        .collect()
}

/// Upstream adjust_ctf_based_on_directions: the all-direction reference mean
/// over that of the dataset's directions, smoothed.
async fn adjust_ctf(core: &Core, rounded: &[(i32, i32)], report: Option<&Report>, session: &Session) -> Result<Vec<f64>, JsValue> {
    let hooks = state::hooks()?;
    let reference = js::settle(js::call(&hooks.fetch_npy, &[CTF_REFERENCE.into()])?).await?;
    let shape: Vec<u32> = js::f64_vec(&js::get(&reference, "shape")).iter().map(|&v| v as u32).collect();
    let lead = usize::from(shape.len() == 5);
    let (Some(&n_elev), Some(&n_azim), Some(&n_ch), Some(&n_samp)) =
        (shape.get(lead), shape.get(lead + 1), shape.get(lead + 2), shape.last())
    else {
        return Err(js::error("CTF reference has an unexpected shape"));
    };
    let values = Float32Array::new(&js::get(&reference, "values"));
    let mut staged = false;
    let all = match state::with(|h| h.ctf_ref_all.clone()) {
        Some(all) => all,
        None => {
            let total = (n_elev * n_azim) as i32;
            let chunk = (total + 5) / 6;
            let mut all = vec![0.0f64; DF_HALF];
            let mut count = 0.0;
            for from in (0..total).step_by(chunk.max(1) as usize) {
                let to = total.min(from + chunk);
                if !staged {
                    session.set_ctf_ref(&values, n_ch, n_samp).await?;
                    staged = true;
                }
                let (sum, n) = session.ctf_db_sum_dirs(&(from..to).collect::<Vec<_>>()).await?;
                all.iter_mut().zip(sum).for_each(|(a, v)| *a += v);
                count += n;
                let fraction = 0.8 + 0.08 * (to as f64 / total as f64);
                Report::say(report, fraction, "Stage 2/6: CTF reference average (sparse adjustment)...").await?;
            }
            if count > 0.0 {
                all.iter_mut().for_each(|a| *a /= count);
            }
            let all = Rc::new(all);
            state::with(|h| h.ctf_ref_all = Some(all.clone()));
            all
        }
    };
    let mut selected: Vec<i32> = Vec::new();
    for &(az, el) in rounded {
        let e = (round_half_even((el as f64 + 60.0) / 5.0) as i64).clamp(0, n_elev as i64 - 1);
        let a = (round_half_even(az as f64 / 5.0) as i64).rem_euclid(n_azim as i64);
        let dir = (e * n_azim as i64 + a) as i32;
        if !selected.contains(&dir) {
            selected.push(dir);
        }
    }
    if !staged {
        session.set_ctf_ref(&values, n_ch, n_samp).await?;
    }
    let (mut sum, count) = session.ctf_db_sum_dirs(&selected).await?;
    if count > 0.0 {
        sum.iter_mut().for_each(|v| *v /= count);
    }
    let adj: Vec<f64> = all.iter().zip(&sum).map(|(&a, &s)| Math::pow(10.0, (a - s) / 20.0)).collect();
    // The reference matrix is several MB: drop the page's parsed copy.
    js::call(&hooks.forget_npy, &[CTF_REFERENCE.into()])?;
    smooth(core, &adj, 12.0)
}
