//! Analyzer-chain kernels ported from js/dsp-utilities.js, js/brir-fft-and-parsers.js (additive ABI-2 exports):
//! biquad/tilt/crossfeed magnitude evaluation over the log grid, BRIR
//! telemetry, and the EffeTune IR preparation (`prepareBrirEffeTune`).
//! Arithmetic order mirrors the JS originals (f64 accumulation, sequential
//! loops in the same order) so results track the JS bootstrap kernels
//! within the ash-core -80 dB gate; inputs are f32 (JS callers already
//! stage Float64 measurement arrays into f32 for the existing WASM paths).

const INV_LN10: f64 = 1.0 / std::f64::consts::LN_10;

/// JS Math.round semantics (ties toward +inf), unlike Rust f64::round.
#[inline]
pub fn js_round(x: f64) -> f64 {
    (x + 0.5).floor()
}

#[inline]
fn fast_log10(x: f64) -> f64 {
    x.ln() * INV_LN10
}

/// js/dsp-utilities.js `evalBiquadMagSq` + the js/calculation-engine.js `10*fastLog10(max(1e-30, magSq))` wrap,
/// for one grid point (trig precomputed by the caller).
#[inline]
pub fn biquad_mag_db_pt(c: &[f64], cos_w: f64, sin_w: f64, cos2_w: f64, sin2_w: f64) -> f64 {
    let num_re = c[0] + c[1] * cos_w + c[2] * cos2_w;
    let num_im = -(c[1] * sin_w + c[2] * sin2_w);
    let den_re = 1.0 + c[3] * cos_w + c[4] * cos2_w;
    let den_im = -(c[3] * sin_w + c[4] * sin2_w);
    let num_mag_sq = num_re * num_re + num_im * num_im;
    let den_mag_sq = (den_re * den_re + den_im * den_im).max(1e-30);
    10.0 * fast_log10((num_mag_sq / den_mag_sq).max(1e-30))
}

/// Grid evaluation with caller-supplied trig tables (js/calculation-engine.js cached tables).
/// `accumulate != 0` adds into `out`, otherwise overwrites.
pub fn eval_biquad_grid_db_trig(
    c: &[f64],
    cos_w: &[f64],
    sin_w: &[f64],
    cos2_w: &[f64],
    sin2_w: &[f64],
    out: &mut [f64],
    accumulate: bool,
) {
    let n = out.len().min(cos_w.len()).min(sin_w.len()).min(cos2_w.len()).min(sin2_w.len());
    #[cfg(all(target_arch = "wasm32", target_feature = "simd128"))]
    unsafe {
        use core::arch::wasm32::*;
        let b0 = f64x2_splat(c[0]);
        let b1 = f64x2_splat(c[1]);
        let b2 = f64x2_splat(c[2]);
        let a1 = f64x2_splat(c[3]);
        let a2 = f64x2_splat(c[4]);
        let one = f64x2_splat(1.0);
        let eps = f64x2_splat(1e-30);
        let cw_p = cos_w.as_ptr();
        let sw_p = sin_w.as_ptr();
        let c2_p = cos2_w.as_ptr();
        let s2_p = sin2_w.as_ptr();
        let mut i = 0;
        let even = n & !1;
        while i < even {
            let cw = v128_load(cw_p.add(i) as *const v128);
            let sw = v128_load(sw_p.add(i) as *const v128);
            let c2 = v128_load(c2_p.add(i) as *const v128);
            let s2 = v128_load(s2_p.add(i) as *const v128);
            let num_re = f64x2_add(f64x2_add(b0, f64x2_mul(b1, cw)), f64x2_mul(b2, c2));
            let num_im = f64x2_neg(f64x2_add(f64x2_mul(b1, sw), f64x2_mul(b2, s2)));
            let den_re = f64x2_add(f64x2_add(one, f64x2_mul(a1, cw)), f64x2_mul(a2, c2));
            let den_im = f64x2_neg(f64x2_add(f64x2_mul(a1, sw), f64x2_mul(a2, s2)));
            let num_sq = f64x2_add(f64x2_mul(num_re, num_re), f64x2_mul(num_im, num_im));
            let den_sq = f64x2_max(f64x2_add(f64x2_mul(den_re, den_re), f64x2_mul(den_im, den_im)), eps);
            let ratio = f64x2_max(f64x2_div(num_sq, den_sq), eps);
            let db0 = 10.0 * fast_log10(f64x2_extract_lane::<0>(ratio));
            let db1 = 10.0 * fast_log10(f64x2_extract_lane::<1>(ratio));
            if accumulate {
                out[i] += db0;
                out[i + 1] += db1;
            } else {
                out[i] = db0;
                out[i + 1] = db1;
            }
            i += 2;
        }
        if i < n {
            let db = biquad_mag_db_pt(c, cos_w[i], sin_w[i], cos2_w[i], sin2_w[i]);
            if accumulate { out[i] += db; } else { out[i] = db; }
        }
        return;
    }
    #[cfg(not(all(target_arch = "wasm32", target_feature = "simd128")))]
    for i in 0..n {
        let db = biquad_mag_db_pt(c, cos_w[i], sin_w[i], cos2_w[i], sin2_w[i]);
        if accumulate {
            out[i] += db;
        } else {
            out[i] = db;
        }
    }
}

/// Grid evaluation computing trig from frequencies (js/peq-workbench.js/js/mushra-loudness-and-generation.js pattern;
/// JS recomputed cos/sin per point per callsite — one point costs one
/// sin_cos here, shared by num/den).
pub fn eval_biquad_grid_db_freqs(
    c: &[f64],
    freqs: &[f64],
    fs: f64,
    out: &mut [f64],
    accumulate: bool,
) {
    let n = out.len().min(freqs.len());
    let two_pi_over_fs = 2.0 * std::f64::consts::PI / fs;
    for i in 0..n {
        let w = two_pi_over_fs * freqs[i];
        let (sin_w, cos_w) = w.sin_cos();
        let (sin2_w, cos2_w) = (2.0 * w).sin_cos();
        let db = biquad_mag_db_pt(c, cos_w, sin_w, cos2_w, sin2_w);
        if accumulate {
            out[i] += db;
        } else {
            out[i] = db;
        }
    }
}

/// js/dsp-utilities.js `evalTiltEqGridDb` inner cascade: 7 first-order shelves
/// (coeffs laid out [b0,b1,a1] per shelf) evaluated with ONE trig pair per
/// grid point (JS called evalFirstOrderIirMagDb per shelf, recomputing
/// cos/sin 7x). `trim_db` is the caller-computed 1 kHz normalization.
pub fn eval_first_order_cascade_grid_db(
    coeffs: &[f64],
    freqs: &[f64],
    fs: f64,
    trim_db: f64,
    out: &mut [f64],
) {
    let nsecs = coeffs.len() / 3;
    let n = out.len().min(freqs.len());
    let two_pi_over_fs = 2.0 * std::f64::consts::PI / fs;
    for i in 0..n {
        let w = two_pi_over_fs * freqs[i];
        let (sin_w, cos_w) = w.sin_cos();
        let mut db = trim_db;
        for s in 0..nsecs {
            let b0 = coeffs[3 * s];
            let b1 = coeffs[3 * s + 1];
            let a1 = coeffs[3 * s + 2];
            let num_re = b0 + b1 * cos_w;
            let num_im = -b1 * sin_w;
            let den_re = 1.0 + a1 * cos_w;
            let den_im = -a1 * sin_w;
            let mag_sq = (num_re * num_re + num_im * num_im)
                / ((den_re * den_re + den_im * den_im).max(1e-30));
            db += 10.0 * mag_sq.max(1e-30).log10();
        }
        out[i] = db;
    }
}

/// js/dsp-utilities.js `evalCrossfeedGridDb` grid loop.
pub fn eval_crossfeed_grid_db(
    x_gain_sq: f64,
    b0: f64,
    a1: f64,
    freqs: &[f64],
    fs: f64,
    out: &mut [f64],
) {
    let n = out.len().min(freqs.len());
    let two_pi_over_fs = 2.0 * std::f64::consts::PI / fs;
    for i in 0..n {
        let w = two_pi_over_fs * freqs[i];
        let (sin_w, cos_w) = w.sin_cos();
        let num_sq = (b0 + b0 * cos_w) * (b0 + b0 * cos_w) + (-b0 * sin_w) * (-b0 * sin_w);
        let den_sq = ((1.0 + a1 * cos_w) * (1.0 + a1 * cos_w) + (-a1 * sin_w) * (-a1 * sin_w))
            .max(1e-30);
        let cross_mag_sq = x_gain_sq * (num_sq / den_sq);
        out[i] = 10.0 * (1.0 + cross_mag_sq).log10();
    }
}

/// RBJ coefficient design mirroring js/dsp-utilities.js
/// `computeBiquadCoeffs` for all shapes (type: 0=pk/peaking, 1=ls/lowshelf,
/// 2=hs/highshelf, 3=lp/lowpass, 4=hp/highpass, 5=bp/bandpass, 6=notch,
/// 7=ap/allpass; unknown codes degenerate to identity, as the JS default
/// branch does). Returns normalized [b0,b1,b2,a1,a2].
pub fn design_biquad_rbj(type_code: i32, f0: f64, gain_db: f64, q: f64, fs: f64) -> [f64; 5] {
    let fc = if f0 == 0.0 || f0.is_nan() { 1000.0 } else { f0 }.clamp(1.0, fs * 0.495);
    let qv = if q == 0.0 || q.is_nan() { 0.70710678 } else { q };
    let qq = qv.max(0.05);
    let d_b_gain = if gain_db.is_nan() { 0.0 } else { gain_db };
    let w0 = 2.0 * std::f64::consts::PI * fc / fs;
    let (sin_w0, cos_w0) = w0.sin_cos();
    let alpha = sin_w0 / (2.0 * qq);
    let a = 10f64.powf(d_b_gain / 40.0);
    let two_sqrt_a_alpha = 2.0 * a.sqrt() * alpha;
    let (b0, b1, b2, a0, a1, a2) = match type_code {
        1 => (
            a * ((a + 1.0) - (a - 1.0) * cos_w0 + two_sqrt_a_alpha),
            2.0 * a * ((a - 1.0) - (a + 1.0) * cos_w0),
            a * ((a + 1.0) - (a - 1.0) * cos_w0 - two_sqrt_a_alpha),
            (a + 1.0) + (a - 1.0) * cos_w0 + two_sqrt_a_alpha,
            -2.0 * ((a - 1.0) + (a + 1.0) * cos_w0),
            (a + 1.0) + (a - 1.0) * cos_w0 - two_sqrt_a_alpha,
        ),
        2 => (
            a * ((a + 1.0) + (a - 1.0) * cos_w0 + two_sqrt_a_alpha),
            -2.0 * a * ((a - 1.0) + (a + 1.0) * cos_w0),
            a * ((a + 1.0) + (a - 1.0) * cos_w0 - two_sqrt_a_alpha),
            (a + 1.0) - (a - 1.0) * cos_w0 + two_sqrt_a_alpha,
            2.0 * ((a - 1.0) - (a + 1.0) * cos_w0),
            (a + 1.0) - (a - 1.0) * cos_w0 - two_sqrt_a_alpha,
        ),
        3 => (
            (1.0 - cos_w0) / 2.0,
            1.0 - cos_w0,
            (1.0 - cos_w0) / 2.0,
            1.0 + alpha,
            -2.0 * cos_w0,
            1.0 - alpha,
        ),
        4 => (
            (1.0 + cos_w0) / 2.0,
            -(1.0 + cos_w0),
            (1.0 + cos_w0) / 2.0,
            1.0 + alpha,
            -2.0 * cos_w0,
            1.0 - alpha,
        ),
        5 => (
            alpha,
            0.0,
            -alpha,
            1.0 + alpha,
            -2.0 * cos_w0,
            1.0 - alpha,
        ),
        6 => (
            1.0,
            -2.0 * cos_w0,
            1.0,
            1.0 + alpha,
            -2.0 * cos_w0,
            1.0 - alpha,
        ),
        7 => (
            1.0 - alpha,
            -2.0 * cos_w0,
            1.0 + alpha,
            1.0 + alpha,
            -2.0 * cos_w0,
            1.0 - alpha,
        ),
        0 => (
            1.0 + alpha * a,
            -2.0 * cos_w0,
            1.0 - alpha * a,
            1.0 + alpha / a,
            -2.0 * cos_w0,
            1.0 - alpha / a,
        ),
        _ => (1.0, 0.0, 0.0, 1.0, 0.0, 0.0),
    };
    [b0 / a0, b1 / a0, b2 / a0, a1 / a0, a2 / a0]
}

/// js/dsp-utilities.js `computeFirstOrderShelfCoeffs`: bilinear 1st-order
/// shelf [b0, b1, a1] normalized by a0.
pub fn first_order_shelf(fc: f64, gain_db: f64, fs: f64) -> [f64; 3] {
    let clamped = if fc == 0.0 || fc.is_nan() { 1000.0 } else { fc }.clamp(1.0, fs * 0.49);
    let g = 10f64.powf((if gain_db.is_nan() { 0.0 } else { gain_db }) / 20.0);
    let sqrt_g = g.sqrt();
    let k = (std::f64::consts::PI * clamped / fs).tan();
    let ks = k * sqrt_g;
    let a0 = ks + 1.0;
    [(ks + g) / a0, (ks - g) / a0, (ks - 1.0) / a0]
}

/// js/dsp-utilities.js `createLogPchipInterpolator` + eval, batched:
/// filter finite f>0/finite db, stable sort by f, dedup near-identical
/// log-freqs (< 1e-7 apart, sequential db averaging), Fritsch-Carlson
/// slopes, Hermite eval at ln(max(1e-3, q)) with endpoint clamping.
pub fn pchip_eval_batch(freqs: &[f64], dbs: &[f64], queries: &[f64], out: &mut [f64]) {
    let mut pts: Vec<(f64, f64)> = freqs
        .iter()
        .zip(dbs.iter())
        .filter(|(f, d)| f.is_finite() && **f > 0.0 && d.is_finite())
        .map(|(f, d)| (*f, *d))
        .collect();
    if pts.is_empty() {
        out.fill(0.0);
        return;
    }
    pts.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap_or(core::cmp::Ordering::Equal));
    let mut dedup: Vec<(f64, f64)> = Vec::with_capacity(pts.len());
    for (f, d) in pts {
        if let Some(last) = dedup.last_mut() {
            if (f.ln() - last.0.ln()).abs() < 1e-7 {
                last.1 = 0.5 * (last.1 + d);
                continue;
            }
        }
        dedup.push((f, d));
    }
    let n = dedup.len();
    if n == 1 {
        out.fill(dedup[0].1);
        return;
    }
    let x: Vec<f64> = dedup.iter().map(|p| p.0.ln()).collect();
    let y: Vec<f64> = dedup.iter().map(|p| p.1).collect();
    let h: Vec<f64> = (0..n - 1).map(|i| x[i + 1] - x[i]).collect();
    let delta: Vec<f64> = (0..n - 1).map(|i| (y[i + 1] - y[i]) / h[i]).collect();
    let mut m = vec![0.0f64; n];
    m[0] = delta[0];
    m[n - 1] = delta[n - 2];
    for i in 1..n - 1 {
        if delta[i - 1] * delta[i] <= 0.0 {
            m[i] = 0.0;
        } else {
            let w1 = 2.0 * h[i] + h[i - 1];
            let w2 = h[i] + 2.0 * h[i - 1];
            m[i] = (w1 + w2) / (w1 / delta[i - 1] + w2 / delta[i]);
        }
    }
    for (qi, o) in queries.iter().zip(out.iter_mut()) {
        let lx = qi.max(1e-3).ln();
        if lx <= x[0] {
            *o = y[0];
            continue;
        }
        if lx >= x[n - 1] {
            *o = y[n - 1];
            continue;
        }
        let mut lo = 0usize;
        let mut hi = n - 1;
        while hi - lo > 1 {
            let mid = (lo + hi) >> 1;
            if x[mid] <= lx {
                lo = mid;
            } else {
                hi = mid;
            }
        }
        let dx = h[lo];
        let t = (lx - x[lo]) / dx;
        let t2 = t * t;
        let t3 = t2 * t;
        let h00 = 2.0 * t3 - 3.0 * t2 + 1.0;
        let h10 = t3 - 2.0 * t2 + t;
        let h01 = -2.0 * t3 + 3.0 * t2;
        let h11 = t3 - t2;
        *o = h00 * y[lo] + h10 * dx * m[lo] + h01 * y[lo + 1] + h11 * dx * m[lo + 1];
    }
}

/// Main-corrections optimizer evaluation (js/main-corrections.js
/// `evaluateBands`): sums per-band magnitude-dB grids over the sub-grid,
/// applies the optional 1 kHz anchor shift, and returns
/// [loss, outCount, maxErrIdx, maxErrSigned]. Accumulation order matches
/// the JS original exactly (bands outer, grid inner, f64 throughout), so
/// coordinate-descent acceptance decisions are unchanged.
/// `bands` is [freq, gain, q, type_code] * n_bands (see design_biquad_rbj);
/// `is1k` is a 0/1 i32 mask (may be empty when `use_anchor` is false).
pub struct FitEval<'a> {
    locked_avg: &'a [f64],
    target_mid: &'a [f64],
    weights: &'a [f64],
    freqs: &'a [f64],
    fs: f64,
    is1k: &'a [i32],
    use_anchor: bool,
    n1k: f64,
    cos_w: Vec<f64>,
    sin_w: Vec<f64>,
    cos2_w: Vec<f64>,
    sin2_w: Vec<f64>,
    sum_dsp: Vec<f64>,
    band_grid: Vec<f64>,
}

impl<'a> FitEval<'a> {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        locked_avg: &'a [f64],
        target_mid: &'a [f64],
        weights: &'a [f64],
        freqs: &'a [f64],
        fs: f64,
        is1k: &'a [i32],
        use_anchor: bool,
        n1k: f64,
    ) -> FitEval<'a> {
        let n = freqs.len();
        let mut cos_w = vec![0.0f64; n];
        let mut sin_w = vec![0.0f64; n];
        let mut cos2_w = vec![0.0f64; n];
        let mut sin2_w = vec![0.0f64; n];
        let two_pi_over_fs = 2.0 * std::f64::consts::PI / fs;
        for i in 0..n {
            let w = two_pi_over_fs * freqs[i];
            let (s, c) = w.sin_cos();
            let (s2, c2) = (2.0 * w).sin_cos();
            sin_w[i] = s;
            cos_w[i] = c;
            sin2_w[i] = s2;
            cos2_w[i] = c2;
        }
        FitEval {
            locked_avg,
            target_mid,
            weights,
            freqs,
            fs,
            is1k,
            use_anchor,
            n1k,
            cos_w,
            sin_w,
            cos2_w,
            sin2_w,
            sum_dsp: vec![0.0f64; n],
            band_grid: vec![0.0f64; n],
        }
    }

    pub fn eval(&mut self, bands: &[f64]) -> [f64; 4] {
        let n = self.freqs.len();
        let n_bands = bands.len() / 4;
        self.sum_dsp.fill(0.0);
        for b in 0..n_bands {
            let c = design_biquad_rbj(bands[4 * b + 3] as i32, bands[4 * b], bands[4 * b + 1], bands[4 * b + 2], self.fs);
            let (cos_w, sin_w, cos2_w, sin2_w) = (&self.cos_w, &self.sin_w, &self.cos2_w, &self.sin2_w);
            eval_biquad_grid_db_trig(&c, cos_w, sin_w, cos2_w, sin2_w, &mut self.band_grid, false);
            for k in 0..n {
                self.sum_dsp[k] += self.band_grid[k];
            }
        }
        let mut anchor_shift = 0.0f64;
        if self.use_anchor && self.n1k > 0.0 {
            let mut s1k = 0.0f64;
            for k in 0..n {
                if self.is1k.get(k).copied().unwrap_or(0) != 0 {
                    s1k += self.sum_dsp[k];
                }
            }
            anchor_shift = -s1k / self.n1k;
        }
        let mut loss = 0.0f64;
        let mut out_count = 0.0f64;
        let mut max_abs_err = 0.0f64;
        let mut max_err_idx = 0.0f64;
        let mut max_err_signed = 0.0f64;
        for k in 0..n {
            let wt = self.weights[k];
            let y = self.locked_avg[k] + self.sum_dsp[k] + anchor_shift;
            let mid_err = self.target_mid[k] - y;
            let abs_err = mid_err.abs();
            if abs_err > 0.75 && self.freqs[k] <= 14000.0 {
                out_count += 1.0;
            }
            loss += wt * (mid_err * mid_err);
            let score_err = wt * abs_err;
            if score_err > max_abs_err {
                max_abs_err = score_err;
                max_err_idx = k as f64;
                max_err_signed = mid_err;
            }
        }
        for b in 0..n_bands {
            let g = bands[4 * b + 1];
            loss += 0.015 * g * g;
        }
        [loss, out_count, max_err_idx, max_err_signed]
    }
}

#[allow(clippy::too_many_arguments)]
pub fn fit_eval_bands(
    locked_avg: &[f64],
    target_mid: &[f64],
    weights: &[f64],
    freqs: &[f64],
    fs: f64,
    bands: &[f64],
    is1k: &[i32],
    use_anchor: bool,
    n1k: f64,
) -> [f64; 4] {
    FitEval::new(locked_avg, target_mid, weights, freqs, fs, is1k, use_anchor, n1k).eval(bands)
}

/// js/main-corrections.js `optimizeCoordinateDescent`: identical candidate
/// order and acceptance rule (loss improvement > 1e-4), bands mutated in
/// place ([freq, gain, q, type_code] * n). Returns the best metrics.
pub fn fit_optimize(ev: &mut FitEval, bands: &mut [f64], passes: usize) -> [f64; 4] {
    let n_bands = bands.len() / 4;
    let f_mults = [0.78f64, 0.90, 0.96, 1.04, 1.11, 1.28];
    let g_deltas = [-3.0f64, -1.4, -0.5, -0.2, 0.2, 0.5, 1.4, 3.0];
    let q_mults = [0.72f64, 0.86, 1.16, 1.38];
    let mut best = ev.eval(bands);
    for _pass in 0..passes {
        let mut improved = false;
        for b in 0..n_bands {
            let o = 4 * b;
            let is_hs = bands[o + 3] as i32 == 2;
            // Frequency candidates (JS also clamps q into the new max here
            // and restores both on reject).
            for &m in &f_mults {
                let prev_f = bands[o];
                let prev_q = bands[o + 2];
                let max_f = if is_hs { 12000.0 } else { 11000.0 };
                let cand_f = (prev_f * m).clamp(20.0, max_f);
                bands[o] = cand_f;
                let max_q_for_f = if is_hs { 1.1 } else if cand_f >= 3800.0 { 1.25 } else { 2.5 };
                if bands[o + 2] > max_q_for_f {
                    bands[o + 2] = max_q_for_f;
                }
                let e = ev.eval(bands);
                if e[0] < best[0] - 1e-4 {
                    best = e;
                    improved = true;
                } else {
                    bands[o] = prev_f;
                    bands[o + 2] = prev_q;
                }
            }
            for &d in &g_deltas {
                let prev_g = bands[o + 1];
                bands[o + 1] = (prev_g + d).clamp(-18.0, 18.0);
                let e = ev.eval(bands);
                if e[0] < best[0] - 1e-4 {
                    best = e;
                    improved = true;
                } else {
                    bands[o + 1] = prev_g;
                }
            }
            for &m in &q_mults {
                let prev_q = bands[o + 2];
                let max_q = if is_hs { 1.1 } else if bands[o] >= 3800.0 { 1.25 } else { 2.5 };
                bands[o + 2] = (prev_q * m).clamp(0.5, max_q);
                let e = ev.eval(bands);
                if e[0] < best[0] - 1e-4 {
                    best = e;
                    improved = true;
                } else {
                    bands[o + 2] = prev_q;
                }
            }
        }
        if !improved {
            break;
        }
    }
    best
}

// ---------------------------------------------------------------------------
// WAV codec (js/brir-fft-and-parsers.js `parseWavBuffer` +
// js/ash-synthesis.js `encode4chWavBuffer` semantics, field-for-field:
// chunk walk order, first-data-break, format set, scaling, header bytes).
// ---------------------------------------------------------------------------

pub const WAV_OK: i32 = 0;
pub const WAV_ERR_TOO_SMALL: i32 = 1;
pub const WAV_ERR_NOT_RIFF: i32 = 2;
pub const WAV_ERR_MISSING: i32 = 3;
pub const WAV_ERR_UNSUPPORTED: i32 = 4;

/// Format codes for wav_decode.
pub const WAV_FMT_F32: i32 = 0;
pub const WAV_FMT_F64: i32 = 1;
pub const WAV_FMT_I16: i32 = 2;
pub const WAV_FMT_I24: i32 = 3;
pub const WAV_FMT_I32: i32 = 4;
pub const WAV_FMT_U8: i32 = 5;

fn rd_u16(d: &[u8], off: usize) -> Option<u16> {
    Some(u16::from_le_bytes([*d.get(off)?, *d.get(off + 1)?]))
}
fn rd_u32(d: &[u8], off: usize) -> Option<u32> {
    Some(u32::from_le_bytes([
        *d.get(off)?,
        *d.get(off + 1)?,
        *d.get(off + 2)?,
        *d.get(off + 3)?,
    ]))
}

/// Parses the RIFF header exactly as the JS original. On success writes
/// [sampleRate, numChannels, numFrames, audioFormat, bitsPerSample,
///  dataOffset, frameBytes, bytesPerSample] (f64) and returns WAV_OK.
pub fn wav_info(data: &[u8], meta: &mut [f64]) -> i32 {
    if data.len() < 44 {
        return WAV_ERR_TOO_SMALL;
    }
    if &data[0..4] != b"RIFF" || &data[8..12] != b"WAVE" {
        return WAV_ERR_NOT_RIFF;
    }
    let mut audio_format: u32 = 1;
    let mut num_channels: u32 = 0;
    let mut sample_rate: u32 = 48000;
    let mut block_align: u32 = 0;
    let mut bits: u32 = 16;
    let mut data_offset: usize = 0;
    let mut data_size: usize = 0;
    let mut have_data = false;
    let mut offset: usize = 12;
    while offset + 8 <= data.len() {
        let id = &data[offset..offset + 4];
        let Some(chunk_size) = rd_u32(data, offset + 4) else { break };
        let body = offset + 8;
        if id == b"fmt " && chunk_size >= 16 {
            let Some(fmt) = rd_u16(data, body) else { break };
            let Some(ch) = rd_u16(data, body + 2) else { break };
            let Some(sr) = rd_u32(data, body + 4) else { break };
            let Some(ba) = rd_u16(data, body + 12) else { break };
            let Some(bp) = rd_u16(data, body + 14) else { break };
            audio_format = fmt as u32;
            num_channels = ch as u32;
            sample_rate = sr;
            block_align = ba as u32;
            bits = bp as u32;
            if audio_format == 0xfffe && chunk_size >= 40 {
                if let Some(sub) = rd_u16(data, body + 24) {
                    audio_format = sub as u32;
                }
            }
        } else if id == b"data" {
            data_offset = body;
            data_size = (chunk_size as usize).min(data.len() - body);
            have_data = true;
            break;
        }
        offset = offset
            .saturating_add(8)
            .saturating_add(chunk_size as usize)
            .saturating_add((chunk_size & 1) as usize);
    }
    if !have_data || num_channels < 1 {
        return WAV_ERR_MISSING;
    }
    let bps = (bits >> 3).max(1) as usize;
    let frame_bytes = if block_align > 0 {
        block_align as usize
    } else {
        num_channels as usize * bps
    };
    if frame_bytes == 0 {
        return WAV_ERR_MISSING;
    }
    let frames = data_size / frame_bytes;
    // Format support mirrors the JS decode branches; 0-frame files never
    // reach a decode branch in JS, so they stay valid for any format.
    // Meta is written before the unsupported return so callers can format
    // the identical error message.
    if frames > 0 && format_code(audio_format, bits).is_none() {
        if meta.len() >= 8 {
            meta[0] = sample_rate as f64;
            meta[1] = num_channels as f64;
            meta[2] = frames as f64;
            meta[3] = audio_format as f64;
            meta[4] = bits as f64;
            meta[5] = data_offset as f64;
            meta[6] = frame_bytes as f64;
            meta[7] = bps as f64;
        }
        return WAV_ERR_UNSUPPORTED;
    }
    if meta.len() >= 8 {
        meta[0] = sample_rate as f64;
        meta[1] = num_channels as f64;
        meta[2] = frames as f64;
        meta[3] = audio_format as f64;
        meta[4] = bits as f64;
        meta[5] = data_offset as f64;
        meta[6] = frame_bytes as f64;
        meta[7] = bps as f64;
    }
    WAV_OK
}

pub fn format_code(audio_format: u32, bits: u32) -> Option<i32> {
    match (audio_format, bits) {
        (3, 32) => Some(WAV_FMT_F32),
        (3, 64) => Some(WAV_FMT_F64),
        (1, 16) => Some(WAV_FMT_I16),
        (1, 24) => Some(WAV_FMT_I24),
        (1, 32) => Some(WAV_FMT_I32),
        (1, 8) => Some(WAV_FMT_U8),
        _ => None,
    }
}

/// Decodes planar channels [channels][frames] f32 from interleaved WAV
/// sample data. Arithmetic matches the JS branches (int scaling exact in
/// f32 for <=24-bit sources; f64 sources cast once to f32).
#[allow(clippy::too_many_arguments)]
pub fn wav_decode(
    data: &[u8],
    out: &mut [f32],
    frames: usize,
    channels: usize,
    data_offset: usize,
    frame_bytes: usize,
    bytes_per_sample: usize,
    code: i32,
) {
    if out.len() < channels * frames {
        return;
    }
    for c in 0..channels {
        let dst = &mut out[c * frames..(c + 1) * frames];
        let chan_off = data_offset + c * bytes_per_sample;
        match code {
            WAV_FMT_F32 => {
                for (f, v) in dst.iter_mut().enumerate() {
                    let p = chan_off + f * frame_bytes;
                    *v = f32::from_le_bytes([data[p], data[p + 1], data[p + 2], data[p + 3]]);
                }
            }
            WAV_FMT_F64 => {
                for (f, v) in dst.iter_mut().enumerate() {
                    let p = chan_off + f * frame_bytes;
                    let mut b = [0u8; 8];
                    b.copy_from_slice(&data[p..p + 8]);
                    *v = f64::from_le_bytes(b) as f32;
                }
            }
            WAV_FMT_I16 => {
                for (f, v) in dst.iter_mut().enumerate() {
                    let p = chan_off + f * frame_bytes;
                    *v = i16::from_le_bytes([data[p], data[p + 1]]) as f32 / 32768.0;
                }
            }
            WAV_FMT_I24 => {
                for (f, v) in dst.iter_mut().enumerate() {
                    let p = chan_off + f * frame_bytes;
                    let b2 = data[p + 2] as i32;
                    let b2s = if b2 >= 128 { b2 - 256 } else { b2 };
                    let val = (b2s << 16) | ((data[p + 1] as i32) << 8) | data[p] as i32;
                    *v = val as f32 / 8388608.0;
                }
            }
            WAV_FMT_I32 => {
                for (f, v) in dst.iter_mut().enumerate() {
                    let p = chan_off + f * frame_bytes;
                    let mut b = [0u8; 4];
                    b.copy_from_slice(&data[p..p + 4]);
                    *v = i32::from_le_bytes(b) as f32 / 2147483648.0;
                }
            }
            WAV_FMT_U8 => {
                for (f, v) in dst.iter_mut().enumerate() {
                    let p = chan_off + f * frame_bytes;
                    *v = (data[p] as f32 - 128.0) / 128.0;
                }
            }
            _ => {}
        }
    }
}

/// Encodes a 4-channel WAV (44-byte canonical header) exactly as the JS
/// encoder: interleaved frames, optional clamp to [-1, 1], PCM24 via
/// round-half-up (JS Math.round) of val*8388607, NaN/±0 mapped to +0
/// (JS `x || 0`). `input` is channel-major [4][frames]. Returns bytes
/// written (0 if the output buffer is too small).
pub fn wav_encode_4ch(
    input: &[f32],
    frames: usize,
    sample_rate: u32,
    is_float: bool,
    clamp_unit: bool,
    out: &mut [u8],
) -> usize {
    let channels = 4usize;
    let bits_per_sample: u32 = if is_float { 32 } else { 24 };
    let bytes_per_sample = (bits_per_sample >> 3) as usize;
    let block_align = channels * bytes_per_sample;
    let data_size = frames * block_align;
    let total = 44 + data_size;
    if out.len() < total || input.len() < channels * frames {
        return 0;
    }
    out[0..4].copy_from_slice(b"RIFF");
    out[4..8].copy_from_slice(&((36 + data_size) as u32).to_le_bytes());
    out[8..12].copy_from_slice(b"WAVE");
    out[12..16].copy_from_slice(b"fmt ");
    out[16..20].copy_from_slice(&16u32.to_le_bytes());
    out[20..22].copy_from_slice(&(if is_float { 3u16 } else { 1u16 }).to_le_bytes());
    out[22..24].copy_from_slice(&(channels as u16).to_le_bytes());
    out[24..28].copy_from_slice(&sample_rate.to_le_bytes());
    out[28..32].copy_from_slice(&(sample_rate.wrapping_mul(block_align as u32)).to_le_bytes());
    out[32..34].copy_from_slice(&(block_align as u16).to_le_bytes());
    out[34..36].copy_from_slice(&(bits_per_sample as u16).to_le_bytes());
    out[36..40].copy_from_slice(b"data");
    out[40..44].copy_from_slice(&(data_size as u32).to_le_bytes());
    // Lengths pre-checked above, so indexing here is unchecked.
    let inp = &input[..channels * frames];
    let dst = &mut out[44..total];
    unsafe {
        if is_float {
            let mut ptr = 0usize;
            for f in 0..frames {
                for c in 0..channels {
                    let raw = *inp.get_unchecked(c * frames + f);
                    let raw = if raw == 0.0 || raw.is_nan() { 0.0 } else { raw };
                    let val = if clamp_unit {
                        if raw > 1.0 { 1.0 } else if raw < -1.0 { -1.0 } else { raw }
                    } else { raw };
                    dst.get_unchecked_mut(ptr..ptr + 4).copy_from_slice(&val.to_le_bytes());
                    ptr += 4;
                }
            }
        } else {
            let mut ptr = 0usize;
            for f in 0..frames {
                for c in 0..channels {
                    let raw = *inp.get_unchecked(c * frames + f);
                    let raw = if raw == 0.0 || raw.is_nan() { 0.0 } else { raw };
                    let val = if clamp_unit {
                        if raw > 1.0 { 1.0 } else if raw < -1.0 { -1.0 } else { raw }
                    } else { raw };
                    // JS Math.round then ToInt32 wrap (non-finite -> 0).
                    // Fast path: integral f64 within i32 range converts exactly.
                    let ivf = js_round(val as f64 * 8388607.0);
                    let iv: i32 = if !ivf.is_finite() {
                        0
                    } else if ivf >= -2147483648.0 && ivf < 2147483648.0 {
                        ivf as i32
                    } else {
                        let m = ivf.rem_euclid(4294967296.0);
                        if m >= 2147483648.0 { (m - 4294967296.0) as i32 } else { m as i32 }
                    };
                    *dst.get_unchecked_mut(ptr) = (iv & 0xff) as u8;
                    *dst.get_unchecked_mut(ptr + 1) = ((iv >> 8) & 0xff) as u8;
                    *dst.get_unchecked_mut(ptr + 2) = ((iv >> 16) & 0xff) as u8;
                    ptr += 3;
                }
            }
        }
    }
    total
}

#[cfg(test)]
mod wav_tests {
    use super::*;

    #[test]
    fn encode_smoke() {
        let frames = 4usize;
        let mut input = vec![0.0f32; 4 * frames];
        input[0] = 0.1;
        input[1] = 0.2;
        let mut out = vec![0u8; 44 + frames * 16];
        let n = wav_encode_4ch(&input, frames, 48000, true, true, &mut out);
        assert_eq!(n, out.len());
        assert_eq!(&out[0..4], b"RIFF");
    }
}

/// js/dsp-utilities.js `evalFirstOrderIirMagDb` for one frequency.
pub fn eval_first_order_db(b0: f64, b1: f64, a1: f64, f: f64, fs: f64) -> f64 {
    let w = 2.0 * std::f64::consts::PI * f / fs;
    let (sin_w, cos_w) = w.sin_cos();
    let num_re = b0 + b1 * cos_w;
    let num_im = -b1 * sin_w;
    let den_re = 1.0 + a1 * cos_w;
    let den_im = -a1 * sin_w;
    let mag_sq = (num_re * num_re + num_im * num_im)
        / ((den_re * den_re + den_im * den_im).max(1e-30));
    10.0 * mag_sq.max(1e-30).log10()
}

/// Complex biquad response on a frequency grid (js/briq-surround.js LFE complex
/// response loop): writes H re/im and |H|^2 per point. Denominator uses
/// the JS `|| 1e-30` fallback (zero -> 1e-30, tiny values kept).
pub fn eval_biquad_complex_freqs(
    c: &[f64],
    freqs: &[f64],
    fs: f64,
    out_re: &mut [f64],
    out_im: &mut [f64],
    out_mag_sq: &mut [f64],
) {
    let n = freqs.len().min(out_re.len()).min(out_im.len()).min(out_mag_sq.len());
    let two_pi_over_fs = 2.0 * std::f64::consts::PI / fs;
    for i in 0..n {
        let w = two_pi_over_fs * freqs[i];
        let (sin_w, cos_w) = w.sin_cos();
        let (sin2_w, cos2_w) = (2.0 * w).sin_cos();
        let br = c[0] + c[1] * cos_w + c[2] * cos2_w;
        let bi = -(c[1] * sin_w + c[2] * sin2_w);
        let ar = 1.0 + c[3] * cos_w + c[4] * cos2_w;
        let ai = -(c[3] * sin_w + c[4] * sin2_w);
        let den_raw = ar * ar + ai * ai;
        let den = if den_raw == 0.0 { 1e-30 } else { den_raw };
        out_re[i] = (br * ar + bi * ai) / den;
        out_im[i] = (bi * ar - br * ai) / den;
        out_mag_sq[i] = (br * br + bi * bi) / den_raw.max(1e-30);
    }
}

/// js/main-corrections.js `refitBands` descent on cached curves:
/// candidates gain -> freq -> Q (fixed multiplier sets), accepted when
/// sumSq improves by > 1e-6. `curves` is [n_bands][n_pts] mutated in
/// place; `bands` is [freq, gain, q, type_code] * n_bands mutated in
/// place; `indices` selects the bands to optimize (empty = all).
/// Trig tables for the fixed eval grid are supplied by the caller.
#[allow(clippy::too_many_arguments)]
pub fn fit_refit(
    curves: &mut [f64],
    target: &[f64],
    bands: &mut [f64],
    indices: &[i32],
    passes: usize,
    fs: f64,
    cos_w: &[f64],
    sin_w: &[f64],
    cos2_w: &[f64],
    sin2_w: &[f64],
) -> [f64; 2] {
    let n_pts = target.len();
    let n_bands = bands.len() / 4;
    if n_pts == 0 || n_bands == 0 || curves.len() < n_bands * n_pts {
        return [f64::NAN, f64::NAN];
    }
    let mut total = vec![0.0f64; n_pts];
    for b in 0..n_bands {
        for k in 0..n_pts {
            total[k] += curves[b * n_pts + k];
        }
    }
    let sum_sq = |tot: &[f64]| -> f64 {
        let mut s = 0.0f64;
        for k in 0..n_pts {
            let d = target[k] - tot[k];
            s += d * d;
        }
        s
    };
    let mut best_sq = sum_sq(&total);
    let idxs: Vec<usize> = if indices.is_empty() {
        (0..n_bands).collect()
    } else {
        indices.iter().map(|&i| i.max(0) as usize).filter(|&i| i < n_bands).collect()
    };
    let g_deltas = [-1.6f64, -0.7, -0.25, -0.08, 0.08, 0.25, 0.7, 1.6];
    let f_mults = [0.88f64, 0.94, 0.975, 1.025, 1.06, 1.13];
    let q_mults = [0.76f64, 0.89, 1.12, 1.31];
    let mut cand_curve = vec![0.0f64; n_pts];
    let mut cand_tot = vec![0.0f64; n_pts];
    let mut rest = vec![0.0f64; n_pts];
    for _pass in 0..passes {
        let mut improved = false;
        for &idx in &idxs {
            let o = 4 * idx;
            for k in 0..n_pts {
                rest[k] = total[k] - curves[idx * n_pts + k];
            }
            // try_candidate closure equivalent (inline): evaluate the
            // candidate band curve, score rest+candidate, accept on
            // improvement > 1e-6 (JS mutates curves[idx] and total).
            let mut try_candidate = |bands_slice: &[f64], curves_slice: &mut [f64], total_slice: &mut [f64], best_sq: &mut f64, cand_curve: &mut [f64], cand_tot: &mut [f64], rest: &[f64]| -> bool {
                let c = design_biquad_rbj(bands_slice[o + 3] as i32, bands_slice[o], bands_slice[o + 1], bands_slice[o + 2], fs);
                eval_biquad_grid_db_trig(&c, cos_w, sin_w, cos2_w, sin2_w, cand_curve, false);
                let mut sq = 0.0f64;
                for k in 0..n_pts {
                    let v = rest[k] + cand_curve[k];
                    cand_tot[k] = v;
                    let d = target[k] - v;
                    sq += d * d;
                }
                if sq < *best_sq - 1e-6 {
                    *best_sq = sq;
                    curves_slice[idx * n_pts..(idx + 1) * n_pts].copy_from_slice(cand_curve);
                    total_slice.copy_from_slice(cand_tot);
                    return true;
                }
                false
            };
            for &dg in &g_deltas {
                let orig = bands[o + 1];
                bands[o + 1] = (orig + dg).clamp(-24.0, 24.0);
                if try_candidate(bands, curves, &mut total, &mut best_sq, &mut cand_curve, &mut cand_tot, &rest) {
                    improved = true;
                } else {
                    bands[o + 1] = orig;
                }
            }
            for &mf in &f_mults {
                let orig = bands[o];
                bands[o] = (orig * mf).clamp(20.0, 20000.0);
                if try_candidate(bands, curves, &mut total, &mut best_sq, &mut cand_curve, &mut cand_tot, &rest) {
                    improved = true;
                } else {
                    bands[o] = orig;
                }
            }
            for &mq in &q_mults {
                let orig = bands[o + 2];
                bands[o + 2] = (orig * mq).clamp(0.2, 24.0);
                if try_candidate(bands, curves, &mut total, &mut best_sq, &mut cand_curve, &mut cand_tot, &rest) {
                    improved = true;
                } else {
                    bands[o + 2] = orig;
                }
            }
        }
        if !improved {
            break;
        }
    }
    // measureError(curves): rmse + maxAbs of |target - total|.
    let mut sum_sq_err = 0.0f64;
    let mut max_abs = 0.0f64;
    for k in 0..n_pts {
        let e = (target[k] - total[k]).abs();
        sum_sq_err += e * e;
        if e > max_abs {
            max_abs = e;
        }
    }
    [(sum_sq_err / n_pts as f64).sqrt(), max_abs]
}

// ---------------------------------------------------------------------------
// Synthesis tail kernels (js/ash-synthesis.js main-thread loops).
// ---------------------------------------------------------------------------

#[inline]
fn db2mag(v: f64) -> f64 {
    10f64.powf(v / 20.0)
}
#[inline]
fn mag2db(v: f64) -> f64 {
    20.0 * v.max(1e-12).log10()
}

/// DF-average stage 1 (js/ash-synthesis.js): mean of per-elevation dB
/// results (skipping all-zero results), median clamp [-20, +40] dB around
/// the median, then dB->mag. `results` is [n_res][half]; writes
/// out_avg_mag[half]. Returns the number of averaged results.
pub fn df_average(results: &[f64], n_res: usize, half: usize, out_avg_mag: &mut [f64]) -> usize {
    let mut avg = vec![0.0f64; half];
    let mut used = 0usize;
    for r in 0..n_res {
        let row = &results[r * half..(r + 1) * half];
        let mut s = 0.0f64;
        for &v in row {
            s += v.abs();
        }
        if s > 0.0 {
            used += 1;
            for b in 0..half {
                avg[b] += row[b];
            }
        }
    }
    if used > 0 {
        let inv = 1.0 / used as f64;
        for v in avg.iter_mut() {
            *v *= inv;
        }
    }
    let mut sorted = avg.clone();
    sorted.sort_by(|a, b| a.total_cmp(b));
    let median_db = sorted[half >> 1];
    for b in 0..half {
        let clamped = avg[b].clamp(median_db - 20.0, median_db + 40.0);
        out_avg_mag[b] = db2mag(clamped);
    }
    used
}

/// DF-average stage 2: optional CTF adjustment on sm_df, invert with the
/// calibration factor, optional retain-mode CTF addition (JS order).
/// `ctf_adj`/`retain_db` empty = absent. Writes out_inv[half].
pub fn df_invert(
    sm_df: &[f64],
    ctf_adj: &[f64],
    retain_db: &[f64],
    calib_factor_up: f64,
    out_inv: &mut [f64],
) {
    let half = sm_df.len().min(out_inv.len());
    let mut sm: Vec<f64> = sm_df[..half].to_vec();
    if !ctf_adj.is_empty() {
        for b in 0..half {
            sm[b] = db2mag(mag2db(sm[b]) + ctf_adj[b] * 0.8);
        }
    }
    for b in 0..half {
        out_inv[b] = db2mag(-mag2db(sm[b]) * calib_factor_up);
    }
    if !retain_db.is_empty() {
        for b in 0..half {
            out_inv[b] = db2mag(mag2db(out_inv[b]) + retain_db[b]);
        }
    }
}

/// Crop-sample preparation (js/ash-synthesis.js): out_abs = |sig|, then
/// divide by peak*2 when peak > 0. Returns the peak.
pub fn crop_abs_normalize(sig: &[f64], out_abs: &mut [f64]) -> f64 {
    let mut pk = 0.0f64;
    for (i, &v) in sig.iter().enumerate().take(out_abs.len()) {
        let a = v.abs();
        out_abs[i] = a;
        if a > pk {
            pk = a;
        }
    }
    if pk > 0.0 {
        let d = pk * 2.0;
        for v in out_abs.iter_mut() {
            *v /= d;
        }
    }
    pk
}

/// In-place f64 scaling (LF-division loops).
pub fn scale_f64_inplace(data: &mut [f64], scale: f64) {
    for v in data.iter_mut() {
        *v *= scale;
    }
}

/// Export scaling into f32 (js/ash-synthesis.js finalChs map).
pub fn scale_to_f32(src: &[f64], scale: f64, out: &mut [f32]) {
    for (i, v) in out.iter_mut().enumerate().take(src.len()) {
        *v = (src[i] * scale) as f32;
    }
}

/// Room fade/delay in place (js/ash-synthesis.js applyFadeDelayInPlace):
/// descending loop, f64 fade gain, f32 storage, zero-filled head.
pub fn fade_delay_inplace(ch: &mut [f32], fade_win: &[f64], delay: usize) {
    let n = ch.len();
    if delay >= n {
        ch.fill(0.0);
        return;
    }
    for i in (delay..n).rev() {
        let src_idx = i - delay;
        let w = if src_idx < fade_win.len() { fade_win[src_idx] } else { 0.0 };
        ch[i] = (ch[src_idx] as f64 * w) as f32;
    }
    ch[..delay].fill(0.0);
}

// ---------------------------------------------------------------------------
// NPY parsing (js/ash-toolset.js parseNpyArrayBuffer semantics: magic,
// v1 u16 / v2+ u32 header length, 'descr'/'shape' extraction, f4/f8 only,
// element count from data length). Error codes: 1 bad magic/short,
// 2 bad header, 3 unsupported dtype, 4 data length not a multiple.
// ---------------------------------------------------------------------------

pub const NPY_OK: i32 = 0;
pub const NPY_ERR_MAGIC: i32 = 1;
pub const NPY_ERR_HEADER: i32 = 2;
pub const NPY_ERR_DTYPE: i32 = 3;
pub const NPY_ERR_LENGTH: i32 = 4;

/// meta: [major, dataOffset, dtypeCode(0=f4,1=f8,2=other), nElems, nDims,
/// descrLen, shape0..shape9 (zero-padded)]. descr bytes (latin1) copied to
/// descr_out (up to descr_cap). Returns NPY_OK/ERR_*.
pub fn npy_info(data: &[u8], meta: &mut [f64], descr_out: &mut [u8]) -> i32 {
    let magic: [u8; 6] = [0x93, b'N', b'U', b'M', b'P', b'Y'];
    if data.len() < 10 || data[0..6] != magic {
        return NPY_ERR_MAGIC;
    }
    let major = data[6] as u32;
    let (hdr_len, hdr_start) = if major == 1 {
        if data.len() < 10 {
            return NPY_ERR_HEADER;
        }
        (u16::from_le_bytes([data[8], data[9]]) as usize, 10usize)
    } else {
        if data.len() < 12 {
            return NPY_ERR_HEADER;
        }
        (
            u32::from_le_bytes([data[8], data[9], data[10], data[11]]) as usize,
            12usize,
        )
    };
    let data_offset = hdr_start.saturating_add(hdr_len);
    if data_offset > data.len() {
        return NPY_ERR_HEADER;
    }
    let header = &data[hdr_start..data_offset];
    // 'descr' extraction mirroring /'descr'\s*:\s*'([^']+)'/
    let find_sub = |needle: &[u8]| -> Option<usize> {
        header.windows(needle.len()).position(|w| w == needle)
    };
    let descr = (|| -> Option<&[u8]> {
        let i = find_sub(b"'descr'")?;
        let mut j = i + 7;
        while j < header.len() && (header[j] as char).is_whitespace() {
            j += 1;
        }
        if j >= header.len() || header[j] != b':' {
            return None;
        }
        j += 1;
        while j < header.len() && (header[j] as char).is_whitespace() {
            j += 1;
        }
        if j >= header.len() || header[j] != b'\'' {
            return None;
        }
        let start = j + 1;
        let end = header[start..].iter().position(|&c| c == b'\'')? + start;
        Some(&header[start..end])
    })();
    let shape_str = (|| -> Option<String> {
        let i = find_sub(b"'shape'")?;
        let mut j = i + 7;
        while j < header.len() && (header[j] as char).is_whitespace() {
            j += 1;
        }
        if j >= header.len() || header[j] != b':' {
            return None;
        }
        j += 1;
        while j < header.len() && (header[j] as char).is_whitespace() {
            j += 1;
        }
        if j >= header.len() || header[j] != b'(' {
            return None;
        }
        let start = j + 1;
        let end = header[start..].iter().position(|&c| c == b')')? + start;
        Some(String::from_utf8_lossy(&header[start..end]).into_owned())
    })();
    let (Some(descr), Some(shape_str)) = (descr, shape_str) else {
        return NPY_ERR_HEADER;
    };
    let mut shape: Vec<i64> = Vec::new();
    for part in shape_str.split(',') {
        let t = part.trim();
        if t.is_empty() {
            continue;
        }
        match t.parse::<i64>() {
            Ok(v) => shape.push(v),
            Err(_) => return NPY_ERR_HEADER,
        }
    }
    if shape.len() > 10 {
        return NPY_ERR_HEADER;
    }
    let dtype_code: i64 = match descr {
        b"<f4" | b"|f4" => 0,
        b"<f8" | b"|f8" => 1,
        _ => 2,
    };
    let copy_n = descr.len().min(descr_out.len());
    descr_out[..copy_n].copy_from_slice(&descr[..copy_n]);
    let elem_size = if dtype_code == 0 { 4usize } else if dtype_code == 1 { 8 } else { 0 };
    let data_len = data.len() - data_offset;
    let n_elems = if elem_size > 0 { data_len / elem_size } else { 0 };
    if meta.len() >= 16 {
        meta[0] = major as f64;
        meta[1] = data_offset as f64;
        meta[2] = dtype_code as f64;
        meta[3] = n_elems as f64;
        meta[4] = shape.len() as f64;
        meta[5] = descr.len() as f64;
        for (i, s) in shape.iter().enumerate() {
            meta[6 + i] = *s as f64;
        }
        for slot in meta.iter_mut().skip(6 + shape.len()) {
            *slot = 0.0;
        }
    }
    if dtype_code == 2 {
        return NPY_ERR_DTYPE;
    }
    if elem_size > 0 && data_len % elem_size != 0 {
        return NPY_ERR_LENGTH;
    }
    NPY_OK
}

/// Decodes NPY data payload (post-info) into f32 (dtype 0) or f64 (dtype
/// 1) output supplied by the caller. `out_f32`/`out_f64` generic over the
/// two via kind flag: kind 4 = f32 out, 8 = f64 out (caller passes the
/// matching buffer through the union pointer params in the export layer).
pub fn npy_decode_f32(data: &[u8], data_offset: usize, out: &mut [f32]) {
    let payload = &data[data_offset.min(data.len())..];
    for (i, v) in out.iter_mut().enumerate() {
        let p = i * 4;
        if p + 4 <= payload.len() {
            *v = f32::from_le_bytes([payload[p], payload[p + 1], payload[p + 2], payload[p + 3]]);
        }
    }
}

pub fn npy_decode_f64(data: &[u8], data_offset: usize, out: &mut [f64]) {
    let payload = &data[data_offset.min(data.len())..];
    for (i, v) in out.iter_mut().enumerate() {
        let p = i * 8;
        if p + 8 <= payload.len() {
            let mut b = [0u8; 8];
            b.copy_from_slice(&payload[p..p + 8]);
            *v = f64::from_le_bytes(b);
        }
    }
}

// ---------------------------------------------------------------------------
// BRIR telemetry (js/brir-fft-and-parsers.js `computeBrirSpectraData` tail / js/ash-worker.js `ashWTelemetry`)
// ---------------------------------------------------------------------------

fn find_peak_sample(arr: &[f32]) -> usize {
    let mut max_v = 0.0f32;
    let mut max_i = 0usize;
    for (i, &v) in arr.iter().enumerate() {
        let a = v.abs();
        if a > max_v {
            max_v = a;
            max_i = i;
        }
    }
    max_i
}

fn calc_c50(arr: &[f32], fs: f64) -> f64 {
    let split = (arr.len() as f64).min(js_round(0.050 * fs)) as usize;
    let (mut e_early, mut e_late) = (0.0f64, 0.0f64);
    for (i, &v) in arr.iter().enumerate() {
        let sq = v as f64 * v as f64;
        if i < split {
            e_early += sq;
        } else {
            e_late += sq;
        }
    }
    if e_late > 1e-24 {
        10.0 * (e_early.max(1e-24) / e_late).log10()
    } else {
        40.0
    }
}

/// Telemetry over the four mapped channels [LL, LR, RL, RR]:
/// out = [itdMs, ild1kDb, c50L, c50R, gain1kDb, rt60Ms,
///        energyLL, energyLR, energyRL, energyRR] (mapped order; the JS
/// outer/inner test uses original-order energies — callers pass channels
/// already mapped and recompute the test from these four sums by applying
/// their index map, or pass originals with idx_* selecting LL/RR).
/// `mag_sq` is the 4xgrid mapped spectra (LL, LR, RL, RR order).
#[allow(clippy::too_many_arguments)]
pub fn brir_telemetry(
    chans: [&[f32]; 4],
    idx_ll: usize,
    idx_rr: usize,
    fs: f64,
    mag_sq: &[f32],
    grid: &[f64],
    out: &mut [f64],
) {
    let ll = chans[idx_ll];
    let rr = chans[idx_rr];
    let len = ll.len();
    let itd_ms = ((find_peak_sample(rr) as f64 - find_peak_sample(ll) as f64) / fs) * 1000.0;
    let c50_l = calc_c50(ll, fs);
    let c50_r = calc_c50(rr, fs);

    // RT60 from the LL decay curve (js/brir-fft-and-parsers.js order: sequential remainder scan).
    let rt60_ms = {
        let mut tot_e = 0.0f64;
        for &v in ll {
            tot_e += v as f64 * v as f64;
        }
        let mut rem_e = tot_e;
        let (mut idx_m5, mut idx_m25) = (-1i64, -1i64);
        for (i, &v) in ll.iter().enumerate() {
            rem_e -= v as f64 * v as f64;
            let db = 10.0 * (rem_e.max(1e-30) / tot_e.max(1e-30)).log10();
            if idx_m5 < 0 && db <= -5.0 {
                idx_m5 = i as i64;
            }
            if idx_m25 < 0 && db <= -25.0 {
                idx_m25 = i as i64;
                break;
            }
        }
        if idx_m5 >= 0 && idx_m25 > idx_m5 {
            ((idx_m25 - idx_m5) as f64 / fs) * 3.0 * 1000.0
        } else {
            (len as f64 / fs) * 1000.0
        }
    };

    let gn = grid.len();
    let (mut e_l1k, mut e_r1k, mut cnt1k) = (0.0f64, 0.0f64, 0usize);
    for i in 0..gn {
        let f = grid[i];
        if (891.0..=1122.0).contains(&f) {
            e_l1k += mag_sq[i] as f64 + mag_sq[2 * gn + i] as f64;
            e_r1k += mag_sq[3 * gn + i] as f64 + mag_sq[gn + i] as f64;
            cnt1k += 1;
        }
    }
    let gain1k_db =
        10.0 * (((e_l1k + e_r1k) / (2 * cnt1k).max(1) as f64).max(1e-24)).log10();
    let ild1k_db = 10.0 * (e_r1k.max(1e-24) / e_l1k.max(1e-24)).log10();

    out[0] = itd_ms;
    out[1] = ild1k_db;
    out[2] = c50_l;
    out[3] = c50_r;
    out[4] = gain1k_db;
    out[5] = rt60_ms;
    for c in 0..4 {
        let mut e = 0.0f64;
        for &v in chans[c] {
            e += v as f64 * v as f64;
        }
        out[6 + c] = e;
    }
}

// ---------------------------------------------------------------------------
// EffeTune IR preparation (js/brir-fft-and-parsers.js `prepareBrirEffeTune` and helpers)
// ---------------------------------------------------------------------------

fn frame_energies_flat(
    buf: &[f64],
    nch: usize,
    stride: usize,
    offset: usize,
    len: usize,
    gains: Option<&[f64]>,
) -> Vec<f64> {
    let mut energies = vec![0.0f64; len];
    for ci in 0..nch {
        let gain = gains.map_or(1.0, |g| g[ci]);
        let row = &buf[ci * stride + offset..ci * stride + offset + len];
        for f in 0..len {
            let s = row[f] * gain;
            energies[f] += s * s;
        }
    }
    energies
}

fn detect_leading_silence(energies: &[f64], fs: f64) -> (usize, usize) {
    // Returns (onsetFrame, leadingSilenceFrames).
    let mut leading = 0usize;
    while leading < energies.len() && energies[leading] <= 1e-20 {
        leading += 1;
    }
    if leading == energies.len() {
        return (0, 0);
    }
    let window_frames = (8.0f64).max(js_round(fs * 0.001)) as usize;
    let mut window_energy = vec![0.0f64; energies.len()];
    let (mut running, mut peak) = (0.0f64, 0.0f64);
    for f in 0..energies.len() {
        running += energies[f];
        if f >= window_frames {
            running -= energies[f - window_frames];
        }
        window_energy[f] = running;
        if running > peak {
            peak = running;
        }
    }
    let threshold = peak * 0.01;
    let mut onset = leading;
    while onset < window_energy.len() && window_energy[onset] < threshold {
        onset += 1;
    }
    if onset == window_energy.len() {
        onset = leading;
    }
    (onset, leading)
}

fn channel_energies_flat(
    buf: &[f64],
    nch: usize,
    stride: usize,
    offset: usize,
    len: usize,
) -> Vec<f64> {
    (0..nch)
        .map(|ci| {
            buf[ci * stride + offset..ci * stride + offset + len]
                .iter()
                .fold(0.0f64, |acc, &v| acc + v * v)
        })
        .collect()
}

fn norm_gains(energies: &[f64], true_stereo: bool) -> Vec<f64> {
    if true_stereo {
        let total: f64 = energies.iter().sum();
        let g = if total > 0.0 {
            (energies.len() as f64 / total).sqrt()
        } else {
            1.0
        };
        vec![g; energies.len()]
    } else {
        energies
            .iter()
            .map(|&e| if e > 0.0 { 1.0 / e.sqrt() } else { 1.0 })
            .collect()
    }
}

fn estimate_rt60_flat(
    buf: &[f64],
    nch: usize,
    stride: usize,
    offset: usize,
    len: usize,
    fs: f64,
    gains: Option<&[f64]>,
) -> Option<f64> {
    let energies = frame_energies_flat(buf, nch, stride, offset, len, gains);
    let mut accumulated = vec![0.0f64; len];
    let mut total = 0.0f64;
    for f in (0..len).rev() {
        total += energies[f];
        accumulated[f] = total;
    }
    if !(total > 0.0) {
        return None;
    }
    let (mut count, mut sum_t, mut sum_db, mut sum_tdb, mut sum_t2) =
        (0.0f64, 0.0f64, 0.0f64, 0.0f64, 0.0f64);
    for f in 0..len {
        let db = 10.0 * (accumulated[f] / total).log10();
        if db > -5.0 || db < -35.0 {
            continue;
        }
        let t = f as f64 / fs;
        count += 1.0;
        sum_t += t;
        sum_db += db;
        sum_tdb += t * db;
        sum_t2 += t * t;
    }
    let den = count * sum_t2 - sum_t * sum_t;
    if count < 8.0 || den == 0.0 {
        return None;
    }
    let slope = (count * sum_tdb - sum_t * sum_db) / den;
    if slope < 0.0 {
        Some(-60.0 / slope)
    } else {
        None
    }
}

#[derive(Clone, Copy)]
struct DecayShape {
    extra_slope: f64,
    offset_db: f64,
}

fn decay_shape(frames: usize, fs: f64, decay_percent: f64, rt60: Option<f64>) -> Option<DecayShape> {
    let rt60 = rt60?;
    if decay_percent == 100.0 || !(rt60 > 0.0) {
        return None;
    }
    let extra_slope = (-60.0 / rt60) * (100.0 / decay_percent - 1.0);
    let end_db = extra_slope * (frames.saturating_sub(1) as f64) / fs;
    Some(DecayShape {
        extra_slope,
        offset_db: if end_db > 0.0 { end_db } else { 0.0 },
    })
}

#[inline]
fn decay_gain(shape: Option<DecayShape>, frame: usize, fs: f64) -> f64 {
    match shape {
        Some(s) => (10f64).powf((s.extra_slope * frame as f64 / fs - s.offset_db) / 20.0),
        None => 1.0,
    }
}

#[inline]
fn fade_out_gain(index: usize, fade_frames: usize) -> f64 {
    let phase = if fade_frames == 1 {
        1.0
    } else {
        index as f64 / (fade_frames - 1) as f64
    };
    0.5 + 0.5 * (std::f64::consts::PI * phase).cos()
}

/// Fused-copy variant of js/03 `prepareBrirEffeTune`.
/// `input` is channel-major f32 [nch][len]; `out` receives [nch][out_frames];
/// `meta` receives [leading, startFrame, initialGains..., finalGains...].
/// Returns out_frames. Single flat f64 work buffer; all passes run in place
/// over [start_frame, len) with the same per-sample operation order as JS.
pub fn prepare_ir(
    input: &[f32],
    nch: usize,
    len: usize,
    fs: f64,
    dc: bool,
    co_ms: f64,
    dt_pct: f64,
    tr_pct: f64,
    out: &mut [f32],
    meta: &mut [f64],
) -> usize {
    let max_frames = len;
    let true_stereo = nch == 4;
    let mut buf: Vec<f64> = input.iter().map(|&v| v as f64).collect();

    let frame_e = frame_energies_flat(&buf, nch, len, 0, len, None);
    let (onset_frame, leading) = detect_leading_silence(&frame_e, fs);
    let mut start_frame = leading;
    if dc {
        let cut_frame = onset_frame as i64 + js_round(co_ms * fs / 1000.0) as i64;
        let after_cut = cut_frame + 1;
        if after_cut > start_frame as i64 {
            start_frame = after_cut as usize;
        }
    }
    if start_frame >= len {
        start_frame = len.saturating_sub(1);
    }

    // Reference pass (dc only): gains/shape/final gains from the
    // leading-trimmed view, as upstream prepareIr computes them.
    let mut reference: Option<(Vec<f64>, Vec<f64>, Option<DecayShape>)> = None;
    if dc {
        let ref_len = len.saturating_sub(leading);
        let initial_gains = norm_gains(
            &channel_energies_flat(&buf, nch, len, leading, ref_len),
            true_stereo,
        );
        let rt60 = estimate_rt60_flat(&buf, nch, len, leading, ref_len, fs, Some(&initial_gains));
        let mut out_frames_req = js_round(ref_len as f64 * tr_pct / 100.0) as i64;
        if out_frames_req < 1 {
            out_frames_req = 1;
        }
        if out_frames_req > max_frames as i64 {
            out_frames_req = max_frames as i64;
        }
        let out_frames_req = (out_frames_req as usize).min(ref_len);
        let shape = decay_shape(ref_len, fs, dt_pct, rt60);
        let truncated = out_frames_req < ref_len;
        let fade_frames = if truncated {
            2048.min(out_frames_req)
        } else {
            0
        };
        let fade_start = out_frames_req - fade_frames;
        let mut energies = vec![0.0f64; nch];
        // Decay gain recurrence: one pow + per-frame multiply (JS calls
        // Math.pow per frame; accumulated rounding stays << 24-bit quantum).
        let (mut dg, dg_step) = match shape {
            Some(s) => (
                decay_gain(shape, 0, fs),
                (10f64).powf(s.extra_slope / (20.0 * fs)),
            ),
            None => (1.0, 1.0),
        };
        for f in 0..out_frames_req {
            let mut fg = 1.0f64;
            if truncated && f >= fade_start {
                fg = fade_out_gain(f - fade_start, fade_frames);
            }
            for ci in 0..nch {
                let s = buf[ci * len + leading + f] * initial_gains[ci] * dg * fg;
                energies[ci] += s * s;
            }
            dg *= dg_step;
        }
        let final_gains = norm_gains(&energies, true_stereo);
        reference = Some((initial_gains, final_gains, shape));
    }

    let work_len = len - start_frame;
    if dc {
        let fade_frames = 64.min(work_len);
        for f in 0..fade_frames {
            let phase = if fade_frames == 1 {
                1.0
            } else {
                f as f64 / (fade_frames - 1) as f64
            };
            let g = 0.5 - 0.5 * (std::f64::consts::PI * phase).cos();
            for ci in 0..nch {
                buf[ci * len + start_frame + f] *= g;
            }
        }
    }
    let initial_gains: Vec<f64> = match &reference {
        Some((g, _, _)) => g.clone(),
        None => norm_gains(
            &channel_energies_flat(&buf, nch, len, start_frame, work_len),
            true_stereo,
        ),
    };
    for ci in 0..nch {
        let g = initial_gains[ci];
        if g != 1.0 {
            let row = &mut buf[ci * len + start_frame..ci * len + start_frame + work_len];
            for v in row.iter_mut() {
                *v *= g;
            }
        }
    }

    let shape: Option<DecayShape> = match &reference {
        Some((_, _, s)) => *s,
        None => {
            let rt60 = estimate_rt60_flat(&buf, nch, len, start_frame, work_len, fs, None);
            decay_shape(work_len, fs, dt_pct, rt60)
        }
    };
    let decay_offset = if reference.is_some() {
        start_frame.saturating_sub(leading)
    } else {
        0
    };
    if let Some(s) = shape {
        let mut g = decay_gain(Some(s), decay_offset, fs);
        let g_step = (10f64).powf(s.extra_slope / (20.0 * fs));
        for f in 0..work_len {
            for ci in 0..nch {
                buf[ci * len + start_frame + f] *= g;
            }
            g *= g_step;
        }
    }

    let mut output_frames = js_round(work_len as f64 * tr_pct / 100.0) as i64;
    if output_frames < 1 {
        output_frames = 1;
    }
    if output_frames > max_frames as i64 {
        output_frames = max_frames as i64;
    }
    let output_frames = output_frames as usize;
    let truncated = output_frames < work_len;
    let out_frames = if truncated { output_frames } else { work_len };
    if truncated {
        let fade_frames = 2048.min(output_frames);
        let fade_start = output_frames - fade_frames;
        for idx in 0..fade_frames {
            let g = fade_out_gain(idx, fade_frames);
            for ci in 0..nch {
                buf[ci * len + start_frame + fade_start + idx] *= g;
            }
        }
    }
    let final_gains: Vec<f64> = match &reference {
        Some((_, g, _)) => g.clone(),
        None => norm_gains(
            &channel_energies_flat(&buf, nch, len, start_frame, out_frames),
            true_stereo,
        ),
    };
    for ci in 0..nch {
        let g = final_gains[ci];
        if g != 1.0 {
            let row = &mut buf[ci * len + start_frame..ci * len + start_frame + out_frames];
            for v in row.iter_mut() {
                *v *= g;
            }
        }
    }

    for ci in 0..nch {
        let src = &buf[ci * len + start_frame..ci * len + start_frame + out_frames];
        let dst = &mut out[ci * out_frames..(ci + 1) * out_frames];
        for (d, &s) in dst.iter_mut().zip(src.iter()) {
            *d = s as f32;
        }
    }
    if meta.len() >= 2 + 2 * nch {
        meta[0] = leading as f64;
        meta[1] = start_frame as f64;
        for ci in 0..nch {
            meta[2 + ci] = initial_gains[ci];
            meta[2 + nch + ci] = final_gains[ci];
        }
    }
    out_frames
}

// ---------------------------------------------------------------------------
// Filter designs (js/ash-toolset.js Kaiser/Bessel/Butterworth, js/mushra
// BS.1770 coefficients) — ported so the ASH worker no longer needs the
// page-script imports for staging helpers.
// ---------------------------------------------------------------------------

fn bessel_i0(x: f64) -> f64 {
    // js/ash-toolset besselI0Ash series.
    let mut sum = 1.0f64;
    let mut term = 1.0f64;
    let x24 = (x * x) / 4.0;
    for k in 1..60 {
        term *= x24 / ((k * k) as f64);
        sum += term;
        if term < sum * 1e-16 {
            break;
        }
    }
    sum
}

/// js/ash-toolset `firwinKaiserLowpassAsh`: normalized Kaiser-windowed sinc lowpass.
pub fn kaiser_lowpass(num_taps: usize, cutoff: f64, beta: f64, out: &mut [f64]) {
    let n = num_taps.min(out.len());
    if n == 0 {
        return;
    }
    let alpha = (num_taps - 1) as f64 / 2.0;
    let i0b = bessel_i0(beta);
    let mut sum = 0.0f64;
    for (i, slot) in out[..n].iter_mut().enumerate() {
        let arg = (2 * i) as f64 / (num_taps - 1).max(1) as f64 - 1.0;
        let win = if num_taps <= 1 {
            1.0
        } else {
            bessel_i0(beta * (1.0 - arg * arg).max(0.0).sqrt()) / i0b
        };
        let m = i as f64 - alpha;
        let u = cutoff * m;
        let sinc = if u.abs() < 1e-15 {
            1.0
        } else {
            (std::f64::consts::PI * u).sin() / (std::f64::consts::PI * u)
        };
        let h = cutoff * sinc * win;
        *slot = h;
        sum += h;
    }
    if sum != 0.0 {
        for v in out[..n].iter_mut() {
            *v /= sum;
        }
    }
}

/// js/ash-toolset `designButterworthSosAsh`. Writes sections as flat
/// [b0,b1,b2,a1,a2] per section; returns section count.
pub fn butterworth_sos(cutoff: f64, fs: f64, order: i32, hp: bool, out: &mut [f64]) -> usize {
    let n_order = (order.max(1)) as usize;
    let wa = 2.0 * fs * (std::f64::consts::PI * cutoff / fs).tan();
    let bilinear_pole = |pre: f64, pim: f64| -> (f64, f64) {
        let (nr, ni) = (2.0 * fs + pre, pim);
        let (dr, di) = (2.0 * fs - pre, -pim);
        let dd = dr * dr + di * di;
        ((nr * dr + ni * di) / dd, (ni * dr - nr * di) / dd)
    };
    let mut secs: Vec<[f64; 5]> = Vec::new();
    let n_pairs = n_order / 2;
    for k in 1..=n_pairs {
        let ang = std::f64::consts::PI / 2.0 + ((2 * k - 1) as f64 * std::f64::consts::PI) / (2.0 * n_order as f64);
        let (zre, zim) = bilinear_pole(wa * ang.cos(), wa * ang.sin());
        let a2 = zre * zre + zim * zim;
        secs.push(if hp {
            [1.0, -2.0, 1.0, -2.0 * zre, a2]
        } else {
            [1.0, 2.0, 1.0, -2.0 * zre, a2]
        });
    }
    if n_order % 2 == 1 {
        let zr = (2.0 * fs - wa) / (2.0 * fs + wa);
        secs.push(if hp {
            [1.0, -1.0, 0.0, -zr, 0.0]
        } else {
            [1.0, 1.0, 0.0, -zr, 0.0]
        });
    }
    let z0inv = if hp { -1.0 } else { 1.0 };
    let mut total = 1.0f64;
    for s in &secs {
        let b_val = s[0] + s[1] * z0inv + s[2] * z0inv * z0inv;
        let a_val = 1.0 + s[3] * z0inv + s[4] * z0inv * z0inv;
        total *= b_val / a_val;
    }
    if total != 0.0 && total.is_finite() && !secs.is_empty() {
        let g = 1.0 / total;
        secs[0][0] *= g;
        secs[0][1] *= g;
        secs[0][2] *= g;
    }
    let n = secs.len().min(out.len() / 5);
    for (i, s) in secs[..n].iter().enumerate() {
        out[i * 5..i * 5 + 5].copy_from_slice(s);
    }
    secs.len()
}

/// js/mushra-loudness-and-generation `computeItuBs1770KWeightingCoeffs`
/// flattened [s1(b0,b1,b2,a1,a2), s2(...)].
pub fn bs1770_coeffs(fs: f64, out: &mut [f64]) {
    if out.len() < 10 {
        return;
    }
    let (f0_1, g_1, q_1) = (1681.974450955533f64, 3.999843853973347f64, 0.7071752369554196f64);
    let k1 = (std::f64::consts::PI * f0_1 / fs).tan();
    let vh = (10f64).powf(g_1 / 20.0);
    let vb = vh.powf(0.4996667741545416);
    let a0_1 = 1.0 + k1 / q_1 + k1 * k1;
    out[0] = (vh + (vb * k1) / q_1 + k1 * k1) / a0_1;
    out[1] = (2.0 * (k1 * k1 - vh)) / a0_1;
    out[2] = (vh - (vb * k1) / q_1 + k1 * k1) / a0_1;
    out[3] = (2.0 * (k1 * k1 - 1.0)) / a0_1;
    out[4] = (1.0 - k1 / q_1 + k1 * k1) / a0_1;
    let (f0_2, q_2) = (38.13547087602444f64, 0.5003270373238773f64);
    let k2 = (std::f64::consts::PI * f0_2 / fs).tan();
    let a0_2 = 1.0 + k2 / q_2 + k2 * k2;
    out[5] = 1.0 / a0_2;
    out[6] = -2.0 / a0_2;
    out[7] = 1.0 / a0_2;
    out[8] = (2.0 * (k2 * k2 - 1.0)) / a0_2;
    out[9] = (1.0 - k2 / q_2 + k2 * k2) / a0_2;
}

/// js/brir-fft-and-parsers.js `applyAuditoryWindow` into `out` (f32). mode: 0=full, 1=20ms, 2=50ms.
pub fn apply_auditory_window(input: &[f32], fs: f64, mode: i32, out: &mut [f32]) {
    let len = input.len().min(out.len());
    if mode == 0 {
        out[..len].copy_from_slice(&input[..len]);
        for v in &mut out[len..] {
            *v = 0.0;
        }
        return;
    }
    let (cutoff_sec, fade_sec) = if mode == 1 {
        (0.020, 0.003)
    } else {
        (0.050, 0.005)
    };
    let cutoff = (len as f64).min(js_round(cutoff_sec * fs)) as usize;
    let fade = (1.0f64).max(js_round(fade_sec * fs)) as usize;
    let fade_start = cutoff.saturating_sub(fade);
    for v in &mut out[..len] {
        *v = 0.0;
    }
    for i in 0..cutoff.min(len) {
        if i < fade_start {
            out[i] = input[i];
        } else {
            let u = (i - fade_start) as f64 / fade as f64;
            let w = 0.5 * (1.0 + (std::f64::consts::PI * u).cos());
            out[i] = input[i] * w as f32;
        }
    }
}
