//! B5 `analyze_chain`: the pure core of `js/calculation-engine.js`
//! `recalculateAll` (steps 1–9), ported behind the oracle in
//! `tests/r2-oracle.mjs`. Step numbering below mirrors the JS comments.
//!
//! Scope contract: briq-surround surround graph mode runs through this entry
//! too (mode 1/2 + packed aggregate from the caller, wrapper-computed
//! via JS `computeUpmix71AggregateSpectra`); post-stage relocation and
//! aggregate application mirror the JS order. No DOM work here;
//! callers apply `state.computed` themselves when wiring lands. All
//! kernels (PCHIP, octave smoothing, biquad/tilt/crossfeed grids) are the
//! crate's existing analyzer/spectrum functions — the already-gated ones
//! the JS glue calls — so this port covers the JS-only orchestration:
//! pipeline walk, BRIR application math, 1 kHz reference/anchor math and
//! target RMSE/adherence.

use std::cell::RefCell;

use serde_json::Value;

use crate::analyzer;
use crate::spectrum;

struct TrigTables {
    fs: f64,
    n: usize,
    first: f64,
    last: f64,
    cos_w: Vec<f64>,
    sin_w: Vec<f64>,
    cos2_w: Vec<f64>,
    sin2_w: Vec<f64>,
}

thread_local! {
    static TRIG_CACHE: RefCell<Option<TrigTables>> = const { RefCell::new(None) };
}

fn with_trig<R>(freqs: &[f64], fs: f64, f: impl FnOnce(&[f64], &[f64], &[f64], &[f64]) -> R) -> R {
    let n = freqs.len();
    let first = freqs.first().copied().unwrap_or(0.0);
    let last = freqs.last().copied().unwrap_or(0.0);
    TRIG_CACHE.with(|cell| {
        let mut guard = cell.borrow_mut();
        let hit = guard.as_ref().is_some_and(|t| {
            t.n == n && t.fs.to_bits() == fs.to_bits()
                && t.first.to_bits() == first.to_bits()
                && t.last.to_bits() == last.to_bits()
        });
        if !hit {
            let mut cos_w = vec![0.0; n];
            let mut sin_w = vec![0.0; n];
            let mut cos2_w = vec![0.0; n];
            let mut sin2_w = vec![0.0; n];
            let k = 2.0 * std::f64::consts::PI / fs;
            for i in 0..n {
                let w = k * freqs[i];
                let (s, c) = w.sin_cos();
                let (s2, c2) = (2.0 * w).sin_cos();
                cos_w[i] = c;
                sin_w[i] = s;
                cos2_w[i] = c2;
                sin2_w[i] = s2;
            }
            *guard = Some(TrigTables { fs, n, first, last, cos_w, sin_w, cos2_w, sin2_w });
        }
        let t = guard.as_ref().unwrap();
        f(&t.cos_w, &t.sin_w, &t.cos2_w, &t.sin2_w)
    })
}

const INV_LN10: f64 = 1.0 / std::f64::consts::LN_10;

#[inline]
fn fast_log10(x: f64) -> f64 {
    x.ln() * INV_LN10
}

fn bytes_at(ptr: usize, len: usize) -> &'static [u8] {
    unsafe { core::slice::from_raw_parts(ptr as *const u8, len) }
}

fn js_num(v: Option<&Value>) -> f64 {
    // JS Number(...) coercion for the value shapes presets actually carry.
    match v {
        Some(Value::Number(n)) => n.as_f64().unwrap_or(0.0),
        Some(Value::String(s)) => {
            let t = s.trim();
            if t.is_empty() {
                0.0
            } else {
                t.parse::<f64>().unwrap_or(f64::NAN)
            }
        }
        Some(Value::Bool(b)) => {
            if *b {
                1.0
            } else {
                0.0
            }
        }
        Some(Value::Null) => 0.0,
        _ => f64::NAN,
    }
}

/// JS `Number(x) || def` (NaN and 0 fall through to def).
fn num_or(v: Option<&Value>, def: f64) -> f64 {
    let n = js_num(v);
    if n == 0.0 || n.is_nan() {
        def
    } else {
        n
    }
}

fn truthy(v: Option<&Value>) -> bool {
    match v {
        Some(Value::Bool(b)) => *b,
        Some(Value::Number(n)) => n.as_f64().map(|x| x != 0.0 && !x.is_nan()).unwrap_or(false),
        Some(Value::String(s)) => !s.is_empty(),
        Some(_) => true,
        None => false,
    }
}

fn str_field<'a>(v: &'a Value, key: &str) -> Option<&'a str> {
    v.get(key).and_then(|x| x.as_str())
}

const NON_GAIN_TYPES: [&str; 6] = ["lp", "hp", "bp", "no", "notch", "ap"];

fn rbj_code(t_lower: &str) -> Option<i32> {
    Some(match t_lower {
        "pk" | "peaking" => 0,
        "ls" | "lowshelf" | "lsc" => 1,
        "hs" | "highshelf" | "hsc" => 2,
        "lp" | "lowpass" => 3,
        "hp" | "highpass" => 4,
        "bp" | "bandpass" => 5,
        "no" | "notch" => 6,
        "ap" | "allpass" => 7,
        _ => return None,
    })
}

/// Mirrors JS `applyOctaveSmoothing` + its wasm glue early exits.
fn smooth_into(input: &[f64], freqs: &[f64], octaves: f64, power: bool, out: &mut [f64]) {
    let n = input.len().min(out.len());
    if n == 0 || octaves <= 1e-5 || freqs.len() < 2 {
        out[..n].copy_from_slice(&input[..n]);
        return;
    }
    let step_oct = (freqs[1] / freqs[0]).log2();
    let sigma = (octaves / (2.0 * (2.0 * std::f64::consts::LN_2).sqrt())) / step_oct;
    if !(sigma >= 0.25) {
        out[..n].copy_from_slice(&input[..n]);
        return;
    }
    spectrum::octave_smoothing(&input[..n], step_oct, octaves, power, &mut out[..n]);
}

/// evalBand1kDb (JS step 7).
fn band_1k(arr: &[f64], freqs: &[f64], power: bool) -> f64 {
    let mut sum = 0.0;
    let mut cnt = 0usize;
    for i in 0..arr.len().min(freqs.len()) {
        if freqs[i] >= 891.0 && freqs[i] <= 1122.0 {
            sum += if power { 10f64.powf(arr[i] * 0.1) } else { arr[i] };
            cnt += 1;
        }
    }
    if cnt == 0 {
        return 0.0;
    }
    let mean = sum / cnt as f64;
    if power {
        10.0 * fast_log10(mean.max(1e-30))
    } else {
        mean
    }
}

struct BrirSpectra<'a> {
    // Packed layout: 12 blocks of n: LLre,LLim,LLms, LRre,LRim,LRms,
    // RLre,RLim,RLms, RRre,RRim,RRms.
    blocks: [&'a [f64]; 12],
}

impl BrirSpectra<'_> {
    fn ll(&self) -> (&[f64], &[f64], &[f64]) {
        (self.blocks[0], self.blocks[1], self.blocks[2])
    }
    fn lr(&self) -> (&[f64], &[f64], &[f64]) {
        (self.blocks[3], self.blocks[4], self.blocks[5])
    }
    fn rl(&self) -> (&[f64], &[f64], &[f64]) {
        (self.blocks[6], self.blocks[7], self.blocks[8])
    }
    fn rr(&self) -> (&[f64], &[f64], &[f64]) {
        (self.blocks[9], self.blocks[10], self.blocks[11])
    }
    /// (eL, eR) un-normalized energies at bin i per sum mode
    /// (0 = incoherent power sum, 1 = ipsi, 2 = coherent).
    fn energies(&self, i: usize, mode: i32) -> (f64, f64) {
        match mode {
            1 => (self.ll().2[i], self.rr().2[i]),
            2 => {
                let re_l = self.ll().0[i] + self.rl().0[i];
                let im_l = self.ll().1[i] + self.rl().1[i];
                let re_r = self.rr().0[i] + self.lr().0[i];
                let im_r = self.rr().1[i] + self.lr().1[i];
                (re_l * re_l + im_l * im_l, re_r * re_r + im_r * im_r)
            }
            _ => (
                self.ll().2[i] + self.rl().2[i],
                self.rr().2[i] + self.lr().2[i],
            ),
        }
    }
}

struct IrParams {
    stage_idx: usize,
    de: bool,
    dl: f64,
    dw: f64,
}

fn pipeline_of(preset: Option<&Value>) -> Vec<Value> {
    match preset.and_then(|p| p.get("pipeline")).and_then(|p| p.as_array()) {
        Some(a) => a.clone(),
        None => Vec::new(),
    }
}

/// isPipelineStageEffectivelyEnabled for stage index `idx`.
fn stage_effectively_enabled(pipe: &[Value], idx: usize) -> bool {
    let Some(target) = pipe.get(idx) else {
        return false;
    };
    let mut section_on = true;
    for (i, s) in pipe.iter().enumerate() {
        if s.get("name").and_then(|v| v.as_str()) == Some("Section") {
            // JS: sectionOn = stage.enabled !== false (missing -> true).
            section_on = !matches!(s.get("enabled"), Some(Value::Bool(false)));
        }
        if i == idx {
            return truthy(target.get("enabled")) && section_on;
        }
    }
    truthy(target.get("enabled"))
}

/// getEffeTuneIrStageParams (analyzer-relevant fields only).
fn ir_stage_params(pipe: &[Value]) -> Option<IrParams> {
    let idx = pipe
        .iter()
        .position(|s| s.get("name").and_then(|v| v.as_str()) == Some("IR Reverb"))?;
    if !stage_effectively_enabled(pipe, idx) {
        return None;
    }
    let p = pipe[idx].get("parameters").cloned().unwrap_or(Value::Null);
    let num_clamped = |key: &str, def: f64, lo: f64, hi: f64| -> f64 {
        match p.get(key) {
            Some(Value::Number(n)) => n.as_f64().unwrap_or(def).clamp(lo, hi),
            _ => def,
        }
    };
    Some(IrParams {
        stage_idx: idx,
        dw: num_clamped("dw", -15.0, -96.0, 12.0),
        dl: num_clamped("dl", 0.0, -96.0, 12.0),
        de: match p.get("de") {
            Some(Value::Bool(b)) => *b,
            _ => true,
        },
    })
}

fn tilt_grid_db(f0: Option<&Value>, sl: Option<&Value>, fs: f64, freqs: &[f64], out: &mut [f64]) {
    let sl = js_num(sl);
    let sl = if sl.is_nan() { 0.0 } else { sl };
    if sl.abs() <= 1e-6 {
        out.fill(0.0);
        return;
    }
    let pivot = num_or(f0, 1000.0).max(1.0);
    let shelf_gain = (1.5 * sl).clamp(-24.0, 24.0);
    let shelf_freqs = [28.0, 79.0, 224.0, 632.0, 1789.0, 5060.0, 14310.0];
    let mut flat = Vec::with_capacity(shelf_freqs.len() * 3);
    let mut cascade_1k = 0.0;
    for fc in shelf_freqs {
        let c = analyzer::first_order_shelf(fc, shelf_gain, fs);
        cascade_1k += analyzer::eval_first_order_db(c[0], c[1], c[2], 1000.0, fs);
        flat.extend_from_slice(&c);
    }
    let trim = (sl * (1000.0 / pivot).log2() - cascade_1k).clamp(-36.0, 36.0);
    analyzer::eval_first_order_cascade_grid_db(&flat, freqs, fs, trim, out);
}

fn crossfeed_grid_db(
    lv: Option<&Value>,
    lf: Option<&Value>,
    fs: f64,
    freqs: &[f64],
    out: &mut [f64],
) {
    let lv_db = match lv {
        None | Some(Value::Null) => -7.8,
        other => js_num(other),
    };
    let x_gain = 10f64.powf(lv_db / 20.0);
    let lf_v = match lf {
        None | Some(Value::Null) => 634.0,
        other => js_num(other),
    };
    let fc = lf_v.clamp(20.0, fs * 0.48);
    let k = (std::f64::consts::PI * fc / fs).tan();
    let b0 = k / (1.0 + k);
    let a1 = (k - 1.0) / (1.0 + k);
    analyzer::eval_crossfeed_grid_db(x_gain * x_gain, b0, a1, freqs, fs, out);
}

#[cfg_attr(feature = "ffi", no_mangle)]
#[allow(clippy::too_many_arguments)]
pub extern "C" fn analyze_chain(
    freq_ptr: usize,
    n_in: i32,
    iem_lf_ptr: usize,
    iem_ld_ptr: usize,
    iem_l_n: i32,
    iem_rf_ptr: usize,
    iem_rd_ptr: usize,
    iem_r_n: i32,
    fs: f64,
    smooth_oct: f64,
    smooth_power: i32,
    anchor_mode: i32,
    trim_db: f64,
    preset_ptr: usize,
    preset_len: i32,
    apo_ptr: usize,
    apo_len: i32,
    brir_loaded: i32,
    sum_mode: i32,
    norm_1k: i32,
    dw_percent: f64,
    sp_ptr: usize,
    target_kind: i32,
    target_slope: f64,
    target_f_ptr: usize,
    target_d_ptr: usize,
    target_n: i32,
    need_preapo: i32,
    want_paths: i32,
    out_base_l: usize,
    out_base_r: usize,
    out_net_l: usize,
    out_net_r: usize,
    out_final_l: usize,
    out_final_r: usize,
    out_target: usize,
    out_preapo: usize,
    out_paths: usize,
    out_meta: usize,
    out_raw_net_l: usize,
    out_raw_net_r: usize,
    surround_mode: i32,
    surround_ptr: usize,
    surround_norm_sq: f64,
) -> i32 {
    let n = crate::n32(n_in);
    if n < 2
        || freq_ptr == 0
        || out_base_l == 0
        || out_base_r == 0
        || out_net_l == 0
        || out_net_r == 0
        || out_final_l == 0
        || out_final_r == 0
        || out_target == 0
        || out_meta == 0
        || (need_preapo != 0 && out_preapo == 0)
        || (want_paths != 0 && out_paths == 0)
        || (surround_mode == 2 && surround_ptr == 0)
        || (brir_loaded != 0 && sp_ptr == 0)
    {
        return -1;
    }
    let freqs: &[f64] = unsafe { crate::sl_f64_c(freq_ptr, n) };
    let slice = |ptr: usize, len: usize| -> Vec<f64> {
        if ptr == 0 || len == 0 {
            Vec::new()
        } else {
            unsafe { crate::sl_f64_c(ptr, len) }.to_vec()
        }
    };
    let iem_lf = slice(iem_lf_ptr, crate::n32(iem_l_n));
    let iem_ld = slice(iem_ld_ptr, crate::n32(iem_l_n));
    let iem_rf = slice(iem_rf_ptr, crate::n32(iem_r_n));
    let iem_rd = slice(iem_rd_ptr, crate::n32(iem_r_n));
    let power_domain = smooth_power != 0;

    let preset: Option<Value> = if preset_len > 0 && preset_ptr != 0 {
        let raw = unsafe { bytes_at(preset_ptr, crate::n32(preset_len)) };
        match serde_json::from_slice::<Value>(raw) {
            Ok(v) => Some(v),
            Err(_) => return -2,
        }
    } else {
        None
    };
    let pipe = pipeline_of(preset.as_ref());

    // 1. Base IEM curves, smoothing, 1 kHz references.
    let eval_points = |pf: &[f64], pd: &[f64], out: &mut [f64]| {
        if pf.is_empty() {
            out.fill(0.0);
        } else if pf.len() == 1 {
            // createLogPchipInterpolator delegates to the same kernel.
            let mut v = [0.0f64; 1];
            analyzer::pchip_eval_batch(pf, pd, &freqs[..1], &mut v);
            out.fill(v[0]);
        } else {
            analyzer::pchip_eval_batch(pf, pd, freqs, out);
        }
    };
    let mut raw_l = vec![0.0; n];
    let mut raw_r = vec![0.0; n];
    eval_points(&iem_lf, &iem_ld, &mut raw_l);
    eval_points(&iem_rf, &iem_rd, &mut raw_r);
    let mut smooth_base_l = vec![0.0; n];
    let mut smooth_base_r = vec![0.0; n];
    smooth_into(&raw_l, freqs, smooth_oct, power_domain, &mut smooth_base_l);
    smooth_into(&raw_r, freqs, smooth_oct, power_domain, &mut smooth_base_r);
    let ref_base_l = band_1k(&smooth_base_l, freqs, power_domain);
    let ref_base_r = band_1k(&smooth_base_r, freqs, power_domain);

    // 2. Cached trig tables (avoids recomputing 2*N sin_cos on every EQ drag).
    with_trig(freqs, fs, |cos_w, sin_w, cos2_w, sin2_w| {
    let (cos_w, sin_w, cos2_w, sin2_w) = (cos_w, sin_w, cos2_w, sin2_w);

    // BRIR spectra views + 1 kHz norm (step 3 preamble).
    let sp_all: Vec<f64> = if brir_loaded != 0 {
        slice(sp_ptr, 12 * n)
    } else {
        Vec::new()
    };
    let spectra = BrirSpectra {
        blocks: [
            if sp_all.is_empty() { &[][..] } else { &sp_all[0 * n..1 * n] },
            if sp_all.is_empty() { &[][..] } else { &sp_all[1 * n..2 * n] },
            if sp_all.is_empty() { &[][..] } else { &sp_all[2 * n..3 * n] },
            if sp_all.is_empty() { &[][..] } else { &sp_all[3 * n..4 * n] },
            if sp_all.is_empty() { &[][..] } else { &sp_all[4 * n..5 * n] },
            if sp_all.is_empty() { &[][..] } else { &sp_all[5 * n..6 * n] },
            if sp_all.is_empty() { &[][..] } else { &sp_all[6 * n..7 * n] },
            if sp_all.is_empty() { &[][..] } else { &sp_all[7 * n..8 * n] },
            if sp_all.is_empty() { &[][..] } else { &sp_all[8 * n..9 * n] },
            if sp_all.is_empty() { &[][..] } else { &sp_all[9 * n..10 * n] },
            if sp_all.is_empty() { &[][..] } else { &sp_all[10 * n..11 * n] },
            if sp_all.is_empty() { &[][..] } else { &sp_all[11 * n..12 * n] },
        ],
    };
    // Surround aggregate (packed magSqL||magSqR) when mode==2.
    let surround_packed: Vec<f64> = if surround_mode == 2 {
        slice(surround_ptr, 2 * n)
    } else {
        Vec::new()
    };
    let mut brir_norm_linear = 1.0;
    if brir_loaded != 0 {
        let mut sum_e = 0.0;
        let mut cnt = 0usize;
        for i in 0..n {
            if freqs[i] >= 891.0 && freqs[i] <= 1122.0 {
                let (el, er) = spectra.energies(i, sum_mode);
                sum_e += 0.5 * (el + er);
                cnt += 1;
            }
        }
        let mean_e = if cnt > 0 { sum_e / cnt as f64 } else { 1.0 };
        if norm_1k != 0 && mean_e > 1e-24 {
            brir_norm_linear = 1.0 / mean_e.sqrt();
        }
    }

    let ir_params = ir_stage_params(&pipe);
    let first_ir_idx = pipe
        .iter()
        .position(|s| s.get("name").and_then(|v| v.as_str()) == Some("IR Reverb"));

    // applyBrirToArrays (JS step 3 closure), override = stage index.
    let mut effe_l = vec![0.0; n];
    let mut effe_r = vec![0.0; n];
    let mut left_count = 0i32;
    let mut right_count = 0i32;
    let mut has_balance = false;
    let mut balance_val = 0.0f64;
    let mut brir_applied = false;

    macro_rules! apply_brir {
        ($override:expr) => {{
            if surround_mode != 0 {
                if surround_mode == 2 {
                    for i in 0..n {
                        effe_l[i] += 10.0 * fast_log10((surround_packed[i] * surround_norm_sq).max(1e-30));
                        effe_r[i] += 10.0 * fast_log10((surround_packed[n + i] * surround_norm_sq).max(1e-30));
                    }
                }
            } else if brir_loaded != 0 {
                let override_idx: Option<usize> = $override;
                let preset_mode = match &ir_params {
                    Some(p) => override_idx.is_none() || override_idx == Some(p.stage_idx),
                    None => false,
                };
                let (dry, wet_lin, n_sq) = if preset_mode {
                    let p = ir_params.as_ref().unwrap();
                    let dry = if !p.de || p.dl <= -96.0 {
                        0.0
                    } else {
                        (p.dl / 20.0 * std::f64::consts::LN_10).exp()
                    };
                    let wet = (p.dw / 20.0 * std::f64::consts::LN_10).exp();
                    (dry, wet, 1.0)
                } else {
                    let wet_pct = (dw_percent / 100.0).clamp(0.0, 1.0);
                    if wet_pct > 1e-6 {
                        let dw_stage_idx = override_idx.or(first_ir_idx);
                        let ir_wet_gain_db = dw_stage_idx
                            .and_then(|idx| pipe.get(idx))
                            .and_then(|s| s.get("parameters"))
                            .and_then(|p| p.get("dw"))
                            .and_then(|v| v.as_f64())
                            .map(|d| d.clamp(-96.0, 12.0))
                            .unwrap_or(0.0);
                        let lin = if ir_wet_gain_db <= -96.0 {
                            0.0
                        } else {
                            (ir_wet_gain_db / 20.0 * std::f64::consts::LN_10).exp()
                        };
                        (1.0 - wet_pct, wet_pct * lin, brir_norm_linear * brir_norm_linear)
                    } else {
                        (1.0, 0.0, 1.0) // wet<=1e-6: JS returns without applying
                    }
                };
                if preset_mode || dw_percent / 100.0 > 1e-6 {
                    for i in 0..n {
                        let (mut wl, mut wr) = spectra.energies(i, sum_mode);
                        wl *= n_sq;
                        wr *= n_sq;
                        let tl = dry * dry + wet_lin * wet_lin * wl;
                        let tr = dry * dry + wet_lin * wet_lin * wr;
                        effe_l[i] += 10.0 * fast_log10(tl.max(1e-30));
                        effe_r[i] += 10.0 * fast_log10(tr.max(1e-30));
                    }
                }
            }
        }};
    }

    // PEQ stage application shared by pipeline + APO-style loops.
    macro_rules! apply_peq_params {
        ($p:expr, $channel:expr, $dst_l:expr, $dst_r:expr) => {{
            let p: &Value = $p;
            let ch = $channel;
            let apply_l = ch == "BOTH" || ch == "L";
            let apply_r = ch == "BOTH" || ch == "R";
            let mg = num_or(p.get("mg"), 0.0);
            if mg != 0.0 {
                if apply_l {
                    for v in $dst_l.iter_mut() {
                        *v += mg;
                    }
                }
                if apply_r {
                    for v in $dst_r.iter_mut() {
                        *v += mg;
                    }
                }
            }
            for b in 0..15 {
                let enabled = p
                    .get(format!("e{b}"))
                    .map(|v| truthy(Some(v)))
                    .unwrap_or(false);
                if !enabled {
                    continue;
                }
                if apply_l {
                    left_count += 1;
                }
                if apply_r {
                    right_count += 1;
                }
                let raw_type = p
                    .get(format!("t{b}"))
                    .and_then(|v| v.as_str())
                    .filter(|s| !s.is_empty())
                    .unwrap_or("pk")
                    .to_lowercase();
                let is_no_gain = NON_GAIN_TYPES.contains(&raw_type.as_str());
                let gain_val = if is_no_gain {
                    0.0
                } else {
                    num_or(p.get(format!("g{b}")), 0.0)
                };
                if !is_no_gain && gain_val.abs() < 1e-6 {
                    continue;
                }
                let mut q_eff = num_or(p.get(format!("q{b}")), 1.0);
                q_eff = q_eff.max(0.1);
                if raw_type == "ls" || raw_type == "hs" {
                    q_eff = q_eff.min(2.0);
                }
                let Some(code) = rbj_code(&raw_type) else {
                    return -3;
                };
                let f0 = match p.get(format!("f{b}")) {
                    Some(Value::Number(v)) => v.as_f64().unwrap_or(1000.0),
                    _ => 1000.0,
                };
                let c = analyzer::design_biquad_rbj(code, f0, gain_val, q_eff, fs);
                if apply_l {
                    analyzer::eval_biquad_grid_db_trig(&c, &cos_w, &sin_w, &cos2_w, &sin2_w, $dst_l, true);
                }
                if apply_r {
                    analyzer::eval_biquad_grid_db_trig(&c, &cos_w, &sin_w, &cos2_w, &sin2_w, $dst_r, true);
                }
            }
        }};
    }

    // 3. Pipeline walk.
    let mut surround_post: Vec<Value> = Vec::new();
    if !pipe.is_empty() {
        let mut section_on = true;
        for (idx, stage) in pipe.iter().enumerate() {
            let name = stage.get("name").and_then(|v| v.as_str()).unwrap_or("");
            if name == "Section" {
                section_on = !matches!(stage.get("enabled"), Some(Value::Bool(false)));
                continue;
            }
            if !truthy(stage.get("enabled")) || !section_on {
                continue;
            }
            if surround_mode != 0 {
                // isUpmix71PostStage (JS): L/R PEQ, Balance, Blend, Crossfeed.
                let ch_val = str_field(stage, "channel").unwrap_or("");
                let is_peq_lr = (name == "15Band PEQ" || name == "PEQ") && (ch_val == "L" || ch_val == "R");
                if is_peq_lr || name == "Stereo Balance" || name == "Stereo Blend" || name == "Crossfeed Filter" {
                    surround_post.push(stage.clone());
                    continue;
                }
            }
            let p = stage.get("parameters").cloned().unwrap_or(Value::Null);
            match name {
                "Volume" => {
                    let vl = num_or(p.get("vl"), 0.0);
                    if vl.abs() > 1e-6 {
                        for i in 0..n {
                            effe_l[i] += vl;
                            effe_r[i] += vl;
                        }
                    }
                }
                "IR Reverb" => {
                    apply_brir!(Some(idx));
                    brir_applied = true;
                }
                "Tilt EQ" => {
                    let mut tilt = vec![0.0; n];
                    tilt_grid_db(p.get("f0"), p.get("sl"), fs, freqs, &mut tilt);
                    for i in 0..n {
                        effe_l[i] += tilt[i];
                        effe_r[i] += tilt[i];
                    }
                }
                "Crossfeed Filter" => {
                    let mut xf = vec![0.0; n];
                    crossfeed_grid_db(p.get("lv"), p.get("lf"), fs, freqs, &mut xf);
                    for i in 0..n {
                        effe_l[i] += xf[i];
                        effe_r[i] += xf[i];
                    }
                }
                "15Band PEQ" | "PEQ" => {
                    let ch_raw = str_field(stage, "channel").unwrap_or("");
                    let ch = if ch_raw == "L" || ch_raw == "R" { ch_raw } else { "BOTH" };
                    apply_peq_params!(&p, ch, &mut effe_l, &mut effe_r);
                }
                "Stereo Balance" => {
                    let bl = num_or(p.get("bl"), 0.0).clamp(-1.0, 1.0);
                    if bl.abs() > 1e-5 {
                        has_balance = true;
                        balance_val = bl;
                        let gl = if bl > 0.0 {
                            20.0 * fast_log10((1.0 - bl).max(1e-6))
                        } else {
                            0.0
                        };
                        let gr = if bl < 0.0 {
                            20.0 * fast_log10((1.0 + bl).max(1e-6))
                        } else {
                            0.0
                        };
                        for i in 0..n {
                            effe_l[i] += gl;
                            effe_r[i] += gr;
                        }
                    }
                }
                _ => {}
            }
        }
    }

    if !brir_applied && (brir_loaded != 0 || surround_mode != 0) {
        let apply_final = match first_ir_idx {
            None => true,
            Some(idx) => stage_effectively_enabled(&pipe, idx),
        };
        if apply_final {
            apply_brir!(None);
        }
    }

    let preapo_raw: Option<Vec<f64>> = if need_preapo != 0 {
        Some((0..n).map(|i| raw_r[i] + effe_r[i]).collect())
    } else {
        None
    };

    // 3b. Surround post-correction stages (after BRIR aggregate and the
    // preApo snapshot above, before APO overlay — JS order).
    if surround_mode != 0 {
        for stage in &surround_post {
            let name = stage.get("name").and_then(|v| v.as_str()).unwrap_or("");
            let p = stage.get("parameters").cloned().unwrap_or(Value::Null);
            match name {
                "Stereo Balance" => {
                    let bl = num_or(p.get("bl"), 0.0).clamp(-1.0, 1.0);
                    if bl.abs() > 1e-5 {
                        has_balance = true;
                        balance_val = bl;
                        let gl = if bl > 0.0 { 20.0 * fast_log10((1.0 - bl).max(1e-6)) } else { 0.0 };
                        let gr = if bl < 0.0 { 20.0 * fast_log10((1.0 + bl).max(1e-6)) } else { 0.0 };
                        for i in 0..n {
                            effe_l[i] += gl;
                            effe_r[i] += gr;
                        }
                    }
                }
                "Crossfeed Filter" => {
                    let mut xf = vec![0.0; n];
                    crossfeed_grid_db(p.get("lv"), p.get("lf"), fs, freqs, &mut xf);
                    for i in 0..n {
                        effe_l[i] += xf[i];
                        effe_r[i] += xf[i];
                    }
                }
                "15Band PEQ" | "PEQ" => {
                    let ch_raw = str_field(stage, "channel").unwrap_or("");
                    let ch = if ch_raw == "L" || ch_raw == "R" { ch_raw } else { "BOTH" };
                    apply_peq_params!(&p, ch, &mut effe_l, &mut effe_r);
                }
                _ => {}
            }
        }
    }


    // 4. APO overlay.
    let mut apo_l = vec![0.0; n];
    let mut apo_r = vec![0.0; n];
    if apo_len > 0 && apo_ptr != 0 {
        let raw = unsafe { bytes_at(apo_ptr, crate::n32(apo_len)) };
        let apo: Value = match serde_json::from_slice(raw) {
            Ok(v) => v,
            Err(_) => return -2,
        };
        if truthy(apo.get("enabled")) {
            let pre = num_or(apo.get("preampDb"), 0.0);
            if pre.abs() > 1e-6 {
                for i in 0..n {
                    apo_l[i] += pre;
                    apo_r[i] += pre;
                }
            }
            let empty = Vec::new();
            let filters = apo.get("filters").and_then(|v| v.as_array()).unwrap_or(&empty);
            for f in filters {
                if !truthy(f.get("enabled")) {
                    continue;
                }
                let ch = f.get("channel").and_then(|v| v.as_str()).unwrap_or("");
                let apply_l = ch == "BOTH" || ch == "L";
                let apply_r = ch == "BOTH" || ch == "R";
                if apply_l {
                    left_count += 1;
                }
                if apply_r {
                    right_count += 1;
                }
                let type_raw = f.get("type").and_then(|v| v.as_str()).unwrap_or("");
                let is_no_gain = NON_GAIN_TYPES.contains(&type_raw);
                let gain_val = if is_no_gain {
                    0.0
                } else {
                    num_or(f.get("gainDb"), 0.0)
                };
                if !is_no_gain && gain_val.abs() < 1e-6 {
                    continue;
                }
                let Some(code) = rbj_code(&type_raw.to_lowercase()) else {
                    return -3;
                };
                let f0 = match f.get("f0") {
                    Some(Value::Number(v)) => v.as_f64().unwrap_or(1000.0),
                    _ => 1000.0,
                };
                let q = num_or(f.get("q"), 1.0);
                let c = analyzer::design_biquad_rbj(code, f0, gain_val, q, fs);
                if apply_l {
                    analyzer::eval_biquad_grid_db_trig(&c, &cos_w, &sin_w, &cos2_w, &sin2_w, &mut apo_l, true);
                }
                if apply_r {
                    analyzer::eval_biquad_grid_db_trig(&c, &cos_w, &sin_w, &cos2_w, &sin2_w, &mut apo_r, true);
                }
            }
        }
    }

    // 5–7. Combine, smooth, anchor.
    let mut net_l = vec![0.0; n];
    let mut net_r = vec![0.0; n];
    let mut raw_final_l = vec![0.0; n];
    let mut raw_final_r = vec![0.0; n];
    for i in 0..n {
        net_l[i] = effe_l[i] + apo_l[i];
        net_r[i] = effe_r[i] + apo_r[i];
        raw_final_l[i] = raw_l[i] + net_l[i];
        raw_final_r[i] = raw_r[i] + net_r[i];
    }
    let mut smooth_final_l = vec![0.0; n];
    let mut smooth_final_r = vec![0.0; n];
    smooth_into(&raw_final_l, freqs, smooth_oct, power_domain, &mut smooth_final_l);
    smooth_into(&raw_final_r, freqs, smooth_oct, power_domain, &mut smooth_final_r);
    let smooth_preapo: Option<Vec<f64>> = preapo_raw.as_ref().map(|raw| {
        let mut o = vec![0.0; n];
        smooth_into(raw, freqs, smooth_oct, power_domain, &mut o);
        o
    });
    let mut smooth_net_l = vec![0.0; n];
    let mut smooth_net_r = vec![0.0; n];
    if smooth_oct > 1e-5 {
        smooth_into(&net_l, freqs, smooth_oct, false, &mut smooth_net_l);
        smooth_into(&net_r, freqs, smooth_oct, false, &mut smooth_net_r);
    } else {
        smooth_net_l.copy_from_slice(&net_l);
        smooth_net_r.copy_from_slice(&net_r);
    }

    let ref_final_l = band_1k(&smooth_final_l, freqs, power_domain);
    let ref_final_r = band_1k(&smooth_final_r, freqs, power_domain);
    let ref_preapo_r = smooth_preapo
        .as_ref()
        .map(|a| band_1k(a, freqs, power_domain))
        .unwrap_or(0.0);
    let (mut anchor_l, mut anchor_r, mut preapo_shift, mut base_anchor_l, mut base_anchor_r) =
        (0.0, 0.0, 0.0, 0.0, 0.0);
    if anchor_mode == 1 {
        // linked
        let mean_final = 0.5 * (ref_final_l + ref_final_r);
        let mean_base = 0.5 * (ref_base_l + ref_base_r);
        anchor_l = -mean_final;
        anchor_r = -mean_final;
        preapo_shift = -ref_preapo_r;
        base_anchor_l = -mean_base;
        base_anchor_r = -mean_base;
    } else if anchor_mode == 2 {
        // independent
        anchor_l = -ref_final_l;
        anchor_r = -ref_final_r;
        preapo_shift = -ref_preapo_r;
        base_anchor_l = -ref_base_l;
        base_anchor_r = -ref_base_r;
    }

    // 8. Target curve + RMSE/adherence.
    let mut target_curve = vec![0.0; n];
    match target_kind {
        1 => {
            for i in 0..n {
                target_curve[i] = target_slope * (freqs[i].max(1e-3) / 1000.0).log2();
            }
        }
        2 => {
            let tf = slice(target_f_ptr, crate::n32(target_n));
            let td = slice(target_d_ptr, crate::n32(target_n));
            if !tf.is_empty() {
                analyzer::pchip_eval_batch(&tf, &td, freqs, &mut target_curve);
            }
        }
        _ => {}
    }
    let mut final_l = vec![0.0; n];
    let mut final_r = vec![0.0; n];
    let mut base_l = vec![0.0; n];
    let mut base_r = vec![0.0; n];
    let mut sum_sq = 0.0;
    let mut within = 0usize;
    for i in 0..n {
        final_l[i] = smooth_final_l[i] + anchor_l + trim_db;
        final_r[i] = smooth_final_r[i] + anchor_r + trim_db;
        base_l[i] = smooth_base_l[i] + base_anchor_l + trim_db;
        base_r[i] = smooth_base_r[i] + base_anchor_r + trim_db;
        let avg = 0.5 * (final_l[i] + final_r[i]);
        let diff = avg - target_curve[i];
        sum_sq += diff * diff;
        if diff.abs() <= 1.5 {
            within += 1;
        }
    }
    let rmse = (sum_sq / n as f64).sqrt();
    let match_pct = within as f64 / n as f64 * 100.0;

    // 9. Individual BRIR paths.
    let paths_out: Option<Vec<f64>> = if want_paths != 0 && brir_loaded != 0 {
        let n_sq = if ir_params.is_some() {
            1.0
        } else {
            brir_norm_linear * brir_norm_linear
        };
        let mags = [spectra.ll().2, spectra.lr().2, spectra.rl().2, spectra.rr().2];
        let mut out = vec![0.0; 4 * n];
        for (k, mag) in mags.iter().enumerate() {
            let mut db = vec![0.0; n];
            for i in 0..n {
                db[i] = 10.0 * fast_log10((mag[i] * n_sq).max(1e-30));
            }
            let mut sm = vec![0.0; n];
            smooth_into(&db, freqs, smooth_oct, power_domain, &mut sm);
            out[k * n..(k + 1) * n].copy_from_slice(&sm);
        }
        Some(out)
    } else {
        None
    };

    // Write outputs.
    let put = |ptr: usize, data: &[f64]| {
        let out = unsafe { crate::sl_f64(ptr, data.len()) };
        out.copy_from_slice(data);
    };
    put(out_base_l, &base_l);
    put(out_base_r, &base_r);
    put(out_net_l, &smooth_net_l);
    put(out_net_r, &smooth_net_r);
    if out_raw_net_l != 0 {
        put(out_raw_net_l, &net_l);
    }
    if out_raw_net_r != 0 {
        put(out_raw_net_r, &net_r);
    }
    put(out_final_l, &final_l);
    put(out_final_r, &final_r);
    put(out_target, &target_curve);
    if need_preapo != 0 {
        if let (Some(sm), Some(_)) = (&smooth_preapo, &preapo_raw) {
            let pre: Vec<f64> = sm.iter().map(|v| v + preapo_shift + trim_db).collect();
            put(out_preapo, &pre);
        }
    }
    if let Some(paths) = &paths_out {
        put(out_paths, paths);
    }
    let meta_out = unsafe { crate::sl_f64(out_meta, 8) };
    meta_out[0] = rmse;
    meta_out[1] = match_pct;
    meta_out[2] = left_count as f64;
    meta_out[3] = right_count as f64;
    meta_out[4] = if has_balance { 1.0 } else { 0.0 };
    meta_out[5] = balance_val;
    meta_out[6] = brir_norm_linear;
    meta_out[7] = if need_preapo != 0 { 1.0 } else { 0.0 };
    1
    })
}
