//! Main-thread synthesis chain: the four true-stereo channels from raw
//! HRIR + room to export, and the EQ FIR design. State stays resident
//! between the stages so nothing is copied back and forth.
//!
//! Arithmetic follows js/ash-synthesis.js (f64 sums and divisions, f32 at kernel
//! boundaries). The EQ design stays in the log domain throughout instead of
//! converting dB <-> magnitude between its smoothing steps.

use std::collections::HashMap;

use crate::dsp::*;
use crate::fft::*;
use crate::session::{Session, DF_HALF, HRIR};
use crate::spectrum::min_phase_from_ln;

const DB_TO_LN: f64 = std::f64::consts::LN_10 / 20.0;

/// Linear <-> log bin mapping for the 32769-bin octave smoothing.
struct LogGrid {
    /// log point -> (bin, fraction)
    fwd: Vec<(u32, f32)>,
    /// bin -> (log point, fraction)
    inv: Vec<(u32, f32)>,
    /// Gaussian per smoothing fraction: (radius, plan).
    kernels: HashMap<u64, (usize, ConvPlan)>,
}

impl LogGrid {
    fn new() -> LogGrid {
        let n = DF_HALF;
        let last = (n - 1) as f64;
        let xs: Vec<f64> = (0..n).map(|j| (last.ln() / last * j as f64).exp()).collect();
        let fwd = xs
            .iter()
            .map(|&x| {
                let j = (x as usize).min(n - 2);
                (j as u32, (x - j as f64) as f32)
            })
            .collect();
        let mut j = 0;
        let inv = (0..n)
            .map(|i| {
                let x = i as f64;
                while j < n - 2 && xs[j + 1] < x {
                    j += 1;
                }
                (j as u32, ((x - xs[j]) / (xs[j + 1] - xs[j])) as f32)
            })
            .collect();
        LogGrid { fwd, inv, kernels: HashMap::new() }
    }

    fn lerp(map: &[(u32, f32)], y: &[f32], out: &mut Vec<f32>) {
        out.clear();
        out.extend(map.iter().map(|&(j, t)| {
            let (a, b) = (y[j as usize], y[j as usize + 1]);
            a + t * (b - a)
        }));
    }

    /// js/ash-toolset.js `smoothGaussianOctaveAsh` on a dB curve.
    fn smooth(&mut self, cache: &mut FftCache, db: &mut Vec<f32>, fraction: f64) {
        let n = DF_HALF;
        let sigma = n as f64 / ((n - 1) as f64).log2() / fraction.max(1e-9) / 2.5;
        let (radius, plan) = self.kernels.entry(fraction.to_bits()).or_insert_with(|| {
            let radius = (4.0 * sigma + 0.5).floor().max(1.0) as usize;
            let k: Vec<f64> = (0..=2 * radius)
                .map(|i| (-0.5 * ((i as f64 - radius as f64) / sigma).powi(2)).exp())
                .collect();
            let sum: f64 = k.iter().sum();
            let k: Vec<f32> = k.iter().map(|v| (v / sum) as f32).collect();
            let len = next_pow2(n + 4 * radius);
            (radius, ConvPlan::build(cache, &k, len))
        });
        let mut log = Vec::with_capacity(n);
        Self::lerp(&self.fwd, db, &mut log);
        let mut ext = Vec::new();
        gaussian_ext(&log, *radius, &mut ext);
        let mut full = vec![0f32; plan.n];
        cache.convolve_real_c(&ext, plan, &mut full);
        let dc = db[0];
        Self::lerp(&self.inv, &full[2 * *radius..2 * *radius + n], db);
        db[0] = dc;
    }
}

#[derive(Default)]
pub struct Chain {
    nfft: usize,
    ts: [Vec<f32>; 4],
    /// Aligned, low-passed, faded sub, `[2][nfft]`.
    pub sub: Vec<f32>,
    pub eq: Vec<f32>,
    eqd: [Vec<f32>; 4],
    grid: Option<LogGrid>,
}

pub struct EqParams {
    pub low_hz: f64,
    pub high_hz: f64,
    pub fs: f64,
    pub smooth_n: f64,
    pub factor: f64,
    pub fir_len: usize,
    pub simple: bool,
}

pub struct LfDesign<'a> {
    pub sub: &'a [f32],
    pub align_lp: &'a [f64],
    pub lp: &'a [f64],
    pub hp: &'a [f64],
    pub fb: bool,
    pub fc: f64,
}

/// js/ash-toolset.js `getCropIndexRelativeAsh(|x| / (2 max|x|), db, 8000, 100)`.
fn crop_index(x: &[f64], threshold_db: f64) -> usize {
    let n = x.len();
    let pk = x.iter().fold(0.0f64, |m, v| m.max(v.abs()));
    let at = |i: usize| if pk > 0.0 { x[i].abs() / (pk * 2.0) } else { x[i].abs() };
    let tail = 8000.min(n >> 1);
    let head = 100.min(n.saturating_sub(1));
    let valid = n - tail;
    if valid == 0 || head >= valid {
        return 0;
    }
    let peak = (head..valid).fold(0.0f64, |m, i| m.max(at(i)));
    if peak <= 0.0 {
        return 0;
    }
    let thr = peak * 10f64.powf(threshold_db.max(-140.0) / 20.0);
    match (0..valid).rev().find(|&i| at(i) > thr) {
        None => 0,
        Some(i) if tail > 0 && i == valid - 1 => n - 1,
        Some(i) => i,
    }
}

impl Session {
    /// Raw channels -> level division, sub alignment, LF stage, crop index.
    /// `cells`: FL L/R, FR L/R, then the elev0/az30 LL reference; `room`: the
    /// matching five channels (or empty). Returns (band level, crop index).
    pub fn ts_stage(
        &mut self,
        cells: &[f32],
        room: &[f32],
        lf: Option<LfDesign>,
        fade: &[f64],
        nfft: usize,
        crop_db: f64,
    ) -> (f64, usize) {
        let mut ch = std::mem::take(&mut self.chain);
        ch.nfft = nfft;
        let raw = |c: usize| -> Vec<f64> {
            let mut v = vec![0.0f64; nfft];
            for (d, &s) in v.iter_mut().zip(&cells[c * HRIR..(c + 1) * HRIR]) {
                *d = s as f64;
            }
            if !room.is_empty() {
                for (d, &s) in v.iter_mut().zip(&room[c * nfft..(c + 1) * nfft]) {
                    *d += s as f64;
                }
            }
            v
        };
        let mut sample = raw(4);
        let sample32: Vec<f32> = sample.iter().map(|&v| v as f32).collect();

        // Mean magnitude over 50-180 Hz.
        let mut spec = vec![Complex::new(0.0f32, 0.0); nfft / 2 + 1];
        self.fft_cache.rfft_c(&sample32, nfft, &mut spec);
        let bin = |hz: f64| ((hz * nfft as f64 / 44100.0) as usize).min(spec.len());
        let band = &spec[bin(50.0)..bin(180.0)];
        let avg = if band.is_empty() {
            0.0
        } else {
            band.iter().map(|c| (c.re * c.re + c.im * c.im).sqrt() as f64).sum::<f64>() / band.len() as f64
        };
        let div = if avg > 0.0 { avg } else { 1.0 };

        for c in 0..4 {
            ch.ts[c] = raw(c).iter().map(|v| (v / div) as f32).collect();
        }
        sample.iter_mut().for_each(|v| *v /= div);

        let mut scratch = std::mem::take(&mut self.sos_scratch);
        ch.sub.clear();
        if let Some(lf) = lf {
            let mut sub = vec![0f32; 2 * nfft];
            self.align_sub_brir(lf.sub, &sample32, lf.align_lp, lf.fc, nfft, &mut sub);
            {
                let (l, r) = sub.split_at_mut(nfft);
                sos_filter_pair_inplace(l, r, lf.lp, lf.fb, &mut scratch);
            }
            let sub64: Vec<f64> = sub.iter().enumerate().map(|(i, &v)| v as f64 * fade[i % nfft]).collect();
            for pair in ch.ts.chunks_mut(2) {
                let [l, r] = pair else { unreachable!() };
                sos_filter_pair_inplace(l, r, lf.hp, lf.fb, &mut scratch);
            }
            let mut s32: Vec<f32> = sample.iter().map(|&v| v as f32).collect();
            if lf.fb {
                sos_filtfilt_inplace(&mut s32, lf.hp, &mut scratch);
            } else {
                sos_filter_inplace(&mut s32, lf.hp, None);
            }
            for ((d, &v), s) in sample.iter_mut().zip(&s32).zip(&sub64) {
                *d = v as f64 + s;
            }
            for (c, ts) in ch.ts.iter_mut().enumerate() {
                for (d, s) in ts.iter_mut().zip(&sub64[(c % 2) * nfft..]) {
                    *d = (*d as f64 + s) as f32;
                }
            }
            ch.sub.extend(sub64.iter().map(|&v| v as f32));
        }
        self.sos_scratch = scratch;
        self.chain = ch;
        (avg, crop_index(&sample, crop_db))
    }

    /// DF average (dB) -> inverse calibration curve (dB), js/ash-synthesis.js stage order.
    pub fn eq_curve(&mut self, avg_db: &[f64], p: &EqParams, adj: &[f64], ctf: &[f64]) -> Vec<f32> {
        let mut sorted = avg_db.to_vec();
        let median = *sorted.select_nth_unstable_by(DF_HALF / 2, f64::total_cmp).1;
        let mut db: Vec<f32> = avg_db
            .iter()
            .map(|v| v.clamp(median - 20.0, median + 40.0) as f32)
            .collect();
        // Level the spectrum ends.
        let res = p.fs / crate::session::DF_NF as f64;
        let high = ((p.high_hz / res).floor() as usize).min(DF_HALF - 1);
        let low = ((p.low_hz / res).floor() as usize).min(high);
        let (vl, vh) = (db[low], db[high.max(1) - 1]);
        db[..low].fill(vl);
        if high > 0 {
            db[high..].fill(vh);
        }
        let mut cache = std::mem::take(&mut self.fft_cache);
        let grid = self.chain.grid.get_or_insert_with(LogGrid::new);
        grid.smooth(&mut cache, &mut db, 12.0);
        grid.smooth(&mut cache, &mut db, p.smooth_n);
        self.fft_cache = cache;
        for (i, v) in db.iter_mut().enumerate() {
            let a = adj.get(i).map_or(0.0, |a| a * 0.8);
            let c = ctf.get(i).copied().unwrap_or(0.0);
            *v = (-(*v as f64 + a) * p.factor + c) as f32;
        }
        db
    }

    /// Minimum-phase FIR for an inverse curve (dB), then the target FIR.
    pub fn eq_design(&mut self, curve: &[f32], p: &EqParams, target: &[f32]) {
        let ln: Vec<f64> = curve.iter().map(|&v| v as f64 * DB_TO_LN).collect();
        let mut fir = vec![0f32; p.fir_len];
        min_phase_from_ln(&mut self.fft64_cache, &ln, crate::session::DF_NF, p.fir_len, p.simple, &mut fir);
        self.eq_finish(&fir, target);
    }

    /// `eq = base * target` (`target` empty = none).
    pub fn eq_finish(&mut self, base: &[f32], target: &[f32]) {
        if target.is_empty() {
            self.chain.eq = base.to_vec();
            return;
        }
        let len = base.len() + target.len() - 1;
        let n = next_pow2(len).max(2);
        let plan = ConvPlan::build(&mut self.fft_cache, target, n);
        let mut full = vec![0f32; n];
        self.fft_cache.convolve_real_c(base, &plan, &mut full);
        full.truncate(len);
        self.chain.eq = full;
    }

    /// EQ (+ legacy biquads) on the cropped channels; channels whose `keep`
    /// bit is clear are silenced. Returns their peak.
    pub fn ts_apply_eq(&mut self, crop: usize, legacy: &[f64], keep: u32) -> f32 {
        let mut ch = std::mem::take(&mut self.chain);
        let n = next_pow2(crop + ch.eq.len().saturating_sub(1)).max(2);
        let plan = ConvPlan::build(&mut self.fft_cache, &ch.eq, n);
        let mut full = std::mem::take(&mut self.full_scratch);
        full.resize(n, 0.0);
        let mut peak = 0.0f32;
        for c in 0..4 {
            let out = &mut ch.eqd[c];
            out.clear();
            if keep >> c & 1 == 0 {
                out.resize(crop, 0.0);
                continue;
            }
            self.fft_cache.convolve_real_c(&ch.ts[c][..crop.min(ch.nfft)], &plan, &mut full);
            out.extend_from_slice(&full[..crop]);
            legacy_eq_inplace(out, legacy);
            peak = peak.max(max_abs_f32(out));
        }
        self.full_scratch = full;
        self.chain = ch;
        peak
    }

    /// Scaled export channels, `[4][crop]`.
    pub fn ts_export(&self, scale: &[f64], out: &mut [f32]) {
        for (c, eqd) in self.chain.eqd.iter().enumerate() {
            for (o, &v) in out[c * eqd.len()..].iter_mut().zip(eqd) {
                *o = (v as f64 * scale[c]) as f32;
            }
        }
    }
}
