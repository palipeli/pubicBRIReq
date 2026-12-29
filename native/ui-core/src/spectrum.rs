//! Playback spectrum of the graph, on a canvas of its own over it: a new
//! spectrum never redraws the graph. The meter tick in `app/engine.rs` calls `draw`
//! (one display rate, one page redraw for both), with no analyser to clear it.

use std::cell::RefCell;

use wasm_bindgen::prelude::*;
use web_sys::{AnalyserNode, CanvasGradient, CanvasRenderingContext2d, HtmlCanvasElement, HtmlSelectElement, Window};

use crate::{dom, graph_render as graph};

const FLOOR_DB: f32 = -120.0;
const TOP_DB: f64 = 6.0;
const TILT_DB_PER_OCTAVE: f64 = 4.5; // around 1 kHz
const SMOOTHING_MS: f64 = 35.0;
const FALL_DB_PER_S: f32 = 70.0;
/// Smaller moves than this in every band are not worth a redraw.
const STILL_DB: f32 = 0.25;
const DETAIL_KEY: &str = "mybrirSpectrumDetail";
const DEFAULT_DETAIL: f64 = 6.0; // bands per octave

/// Fast `10 * log10(x)` from IEEE-754 bits (max error < 0.004 dB over positive floats).
#[inline(always)]
fn fast_db(x: f32) -> f32 {
    if !(x > 1e-20) {
        return -200.0;
    }
    let bits = x.to_bits();
    let exp = ((bits >> 23) as i32) - 127;
    let m = f32::from_bits((bits & 0x007f_ffff) | 0x3f80_0000);
    // Minimax degree-3 approximation of log2(m) on [1, 2).
    let log2 = exp as f32 + (m - 1.0) * (1.441_692 + (m - 1.0) * (-0.703_206 + (m - 1.0) * (0.371_461 - 0.109_947 * (m - 1.0))));
    log2 * (10.0 * std::f32::consts::LOG10_2)
}

/// Power of a level in dB, within 0.001 dB: `powf` for every bin took more time
/// than the FFT and the drawing together.
#[inline(always)]
fn power(db: f32) -> f32 {
    let x = db.max(-200.0) * (std::f32::consts::LOG2_10 / 10.0);
    let whole = x.floor();
    let f = x - whole;
    let mantissa = 1.0 + f * (0.695_976_1 + f * (0.224_940_4 + f * 0.079_083_5));
    mantissa * f32::from_bits(((whole as i32 + 127) << 23) as u32)
}

/// Sum of `power(db)` over a contiguous slice of FFT bins, vectorized 4-wide with SIMD128.
#[inline]
fn sum_power(slice: &[f32]) -> f32 {
    #[cfg(all(target_arch = "wasm32", target_feature = "simd128"))]
    unsafe {
        use core::arch::wasm32::*;
        let n = slice.len();
        let p = slice.as_ptr();
        let mut i = 0;
        let mut acc = f32x4_splat(0.0);
        let floor = f32x4_splat(-200.0);
        let scale = f32x4_splat(std::f32::consts::LOG2_10 / 10.0);
        let c0 = f32x4_splat(1.0);
        let c1 = f32x4_splat(0.695_976_1);
        let c2 = f32x4_splat(0.224_940_4);
        let c3 = f32x4_splat(0.079_083_5);
        let bias = i32x4_splat(127);
        while i + 4 <= n {
            let db = v128_load(p.add(i) as *const v128);
            let x = f32x4_mul(f32x4_pmax(floor, db), scale);
            let whole = f32x4_floor(x);
            let f = f32x4_sub(x, whole);
            let m = f32x4_add(c0, f32x4_mul(f, f32x4_add(c1, f32x4_mul(f, f32x4_add(c2, f32x4_mul(f, c3))))));
            let exp = i32x4_shl(i32x4_add(i32x4_trunc_sat_f32x4(whole), bias), 23);
            acc = f32x4_add(acc, f32x4_mul(m, exp));
            i += 4;
        }
        let s = f32x4_add(acc, i32x4_shuffle::<2, 3, 0, 1>(acc, acc));
        let s = f32x4_add(s, i32x4_shuffle::<1, 0, 3, 2>(s, s));
        let mut total = f32x4_extract_lane::<0>(s);
        while i < n {
            total += power(*p.add(i));
            i += 1;
        }
        return total;
    }
    #[cfg(not(all(target_arch = "wasm32", target_feature = "simd128")))]
    slice.iter().map(|&db| power(db)).sum()
}

/// Reads levels at fractional-octave bands from an FFT.
struct Bands {
    /// First bin, last bin (inclusive), tilt in dB. Bands narrower than a bin
    /// read between two: the last is then the first plus one, `mix` its share.
    bands: Vec<(usize, usize, Option<f32>, f32)>,
}

impl Bands {
    fn new(f_min: f64, f_max: f64, per_octave: f64, bin_hz: f64, bins: usize) -> Bands {
        let count = ((f_max / f_min).log2() * per_octave).ceil().max(1.0) as usize;
        let last_bin = bins.saturating_sub(1);
        let bands = (0..=count)
            .map(|i| {
                let f = f_min * (f_max / f_min).powf(i as f64 / count as f64);
                let half = 2f64.powf(0.5 / per_octave);
                let (lo, hi) = ((f / half / bin_hz).ceil() as usize, (f * half / bin_hz).floor() as usize);
                let tilt = (TILT_DB_PER_OCTAVE * (f / 1000.0).log2()) as f32;
                if hi > lo {
                    (lo.min(last_bin), hi.min(last_bin), None, tilt)
                } else {
                    let at = f / bin_hz;
                    let first = (at as usize).min(last_bin);
                    (first, (first + 1).min(last_bin), Some((at - first as f64).clamp(0.0, 1.0) as f32), tilt)
                }
            })
            .collect();
        Bands { bands }
    }

    /// Mean power of each band in dB (the level of noise stays the same for
    /// every detail setting).
    fn read(&self, bins: &[f32], out: &mut Vec<f32>) {
        out.clear();
        out.extend(self.bands.iter().map(|&(lo, hi, mix, tilt)| {
            let mean = match mix {
                Some(m) => power(bins[lo]) * (1.0 - m) + power(bins[hi]) * m,
                None => sum_power(&bins[lo..=hi]) / (hi - lo + 1) as f32,
            };
            (fast_db(mean) + tilt).max(FLOOR_DB)
        }));
    }
}

#[derive(Default)]
struct Spectrum {
    detail: f64,
    /// What `bands` was made for: view, detail, bin width, bins.
    key: [f64; 5],
    bands: Option<Bands>,
    window: Option<Window>,
    /// The analyser read last, its sample rate, bin count, and last smoothing constant.
    source: Option<(AnalyserNode, f64, u32, f64)>,
    bins: Vec<f32>,
    levels: Vec<f32>,
    drawn: Vec<f32>,
    drawn_size: (f64, f64, bool),
    visible: bool,
    allocated: bool,
    target: Option<(HtmlCanvasElement, CanvasRenderingContext2d)>,
    /// The fill gradient and stroke style, for the plot height and theme they were made for.
    fill: Option<(CanvasGradient, JsValue, f64, bool)>,
}

thread_local! {
    static SPECTRUM: RefCell<Spectrum> = RefCell::default();
}

fn canvas(window: &Window) -> Option<(HtmlCanvasElement, CanvasRenderingContext2d)> {
    let canvas: HtmlCanvasElement = dom::by_id(&window.document()?, "spectrumCanvas")?.dyn_into().ok()?;
    let ctx = canvas.get_context("2d").ok()??.dyn_into().ok()?;
    Some((canvas, ctx))
}

impl Spectrum {
    fn canvas(&mut self, window: &Window) -> Option<(HtmlCanvasElement, CanvasRenderingContext2d)> {
        if self.target.is_none() {
            self.target = canvas(window);
        }
        self.target.clone()
    }

    /// Between sounds only the picture goes; `free` gives the memory back too.
    fn clear(&mut self, window: &Window, free: bool) {
        self.drawn.clear();
        if free {
            self.source = None;
        }
        if !(std::mem::take(&mut self.visible) || free && self.allocated) {
            return;
        }
        let Some((canvas, ctx)) = self.canvas(window) else { return };
        if free {
            canvas.set_width(0);
            canvas.set_height(0);
            self.allocated = false;
        } else {
            ctx.clear_rect(0.0, 0.0, canvas.width() as f64, canvas.height() as f64);
        }
    }

    /// Returns whether anything is left to show or fade out.
    fn frame(&mut self, window: &Window, analyser: &AnalyserNode, playing: bool, dt_ms: f64) -> bool {
        if playing {
            self.read(analyser, dt_ms);
        } else {
            let fall = FALL_DB_PER_S * dt_ms as f32 / 1000.0;
            self.levels.iter_mut().for_each(|v| *v = (*v - fall).max(FLOOR_DB));
        }
        if self.levels.iter().all(|&v| v <= FLOOR_DB) {
            self.clear(window, !playing);
            return false;
        }
        let (width, height) = graph::size();
        let look = (width, height, graph::is_light(window));
        let still = self.drawn.len() == self.levels.len()
            && self.drawn_size == look
            && self.drawn.iter().zip(&self.levels).all(|(a, b)| (a - b).abs() < STILL_DB);
        if !still {
            self.draw(window, look);
        }
        true
    }

    fn read(&mut self, analyser: &AnalyserNode, dt_ms: f64) {
        // Another analyser belongs to another context.
        let (rate, count, prev_smooth) = match &self.source {
            Some((known, rate, count, sm)) if known == analyser => (*rate, *count, *sm),
            _ => {
                let count = analyser.frequency_bin_count();
                if count == 0 {
                    return;
                }
                let rate = f64::from(analyser.context().sample_rate());
                self.source = Some((analyser.clone(), rate, count, -1.0));
                (rate, count, -1.0)
            }
        };
        if count == 0 {
            return;
        }
        // The analyser smooths once per read, so scale it to the frame time.
        let smooth = (-dt_ms / SMOOTHING_MS).exp();
        if (smooth - prev_smooth).abs() > 0.005 {
            analyser.set_smoothing_time_constant(smooth);
            if let Some(s) = &mut self.source {
                s.3 = smooth;
            }
        }
        if self.bins.len() != count as usize {
            self.bins.resize(count as usize, 0.0);
        }
        analyser.get_float_frequency_data(&mut self.bins);

        let (f_min, f_max) = graph::freq_range();
        let key = [f_min, f_max, self.detail, rate / (2.0 * count as f64), count as f64];
        if self.bands.is_none() || self.key != key {
            self.key = key;
            self.bands = Some(Bands::new(f_min, f_max, self.detail, key[3], count as usize));
        }
        if let Some(bands) = &self.bands {
            bands.read(&self.bins, &mut self.levels);
        }
    }

    fn draw(&mut self, window: &Window, look: (f64, f64, bool)) {
        let Some((canvas, ctx)) = self.canvas(window) else { return };
        let (width, height, is_light) = look;
        let (left, top) = (graph::PAD_LEFT, graph::PAD_TOP);
        let plot_w = (width - left - graph::PAD_RIGHT).max(50.0);
        let plot_h = (height - top - graph::PAD_BOTTOM).max(50.0);
        let bottom = top + plot_h;
        // One pixel per CSS pixel: a soft shape needs no Retina resolution, and
        // it is a quarter of the pixels to paint and keep.
        if canvas.width() != width as u32 || canvas.height() != height as u32 {
            canvas.set_width(width as u32);
            canvas.set_height(height as u32);
        } else {
            ctx.clear_rect(left - 1.0, top - 1.0, plot_w + 2.0, plot_h + 2.0);
        }
        let step = plot_w / (self.levels.len().max(2) - 1) as f64;
        let y = |db: f32| {
            bottom - ((db as f64 - FLOOR_DB as f64) / (TOP_DB - FLOOR_DB as f64)).clamp(0.0, 1.0) * plot_h
        };
        let (fill, stroke) = graph::spectrum_colours(is_light);
        if !matches!(&self.fill, Some((_, _, b, l)) if *b == bottom && *l == is_light) {
            let gradient = ctx.create_linear_gradient(0.0, top, 0.0, bottom);
            for (at, colour) in [0.0, 0.55, 1.0].into_iter().zip(fill) {
                let _ = gradient.add_color_stop(at, colour);
            }
            self.fill = Some((gradient, JsValue::from_str(stroke), bottom, is_light));
        }
        if let Some((gradient, stroke_style, ..)) = &self.fill {
            // Build the curve once into a Path2d so fill and stroke share it with half the WASM->JS calls.
            if let Ok(stroke_path) = web_sys::Path2d::new() {
                stroke_path.move_to(left, y(self.levels[0]));
                for (i, pair) in self.levels.windows(2).enumerate() {
                    let x = left + i as f64 * step;
                    let y0 = y(pair[0]);
                    stroke_path.quadratic_curve_to(x, y0, x + step * 0.5, (y0 + y(pair[1])) * 0.5);
                }
                stroke_path.line_to(left + plot_w, y(*self.levels.last().unwrap_or(&FLOOR_DB)));
                if let Ok(fill_path) = web_sys::Path2d::new() {
                    fill_path.add_path(&stroke_path);
                    fill_path.line_to(left + plot_w, bottom);
                    fill_path.line_to(left, bottom);
                    fill_path.close_path();
                    ctx.set_fill_style(gradient);
                    ctx.fill_with_path_2d(&fill_path);
                }
                ctx.set_stroke_style(stroke_style);
                ctx.set_line_width(1.1);
                ctx.stroke_with_path(&stroke_path);
            }
        }
        self.drawn.clone_from(&self.levels);
        self.drawn_size = look;
        self.visible = true;
        self.allocated = true;
    }
}

fn storage(window: &Window) -> Option<web_sys::Storage> {
    window.local_storage().ok()?
}

pub fn init(window: &Window) {
    let select: Option<HtmlSelectElement> = window
        .document()
        .and_then(|d| dom::by_id(&d, "spectrumDetailSelect"))
        .and_then(|e| e.dyn_into().ok());
    if let Some(select) = select {
        if let Some(saved) = storage(window).and_then(|s| s.get_item(DETAIL_KEY).ok()?) {
            select.set_value(&saved);
        }
        let read = {
            let select = select.clone();
            move || select.value().parse().unwrap_or(DEFAULT_DETAIL)
        };
        if select.selected_index() < 0 {
            select.set_value(&DEFAULT_DETAIL.to_string());
        }
        SPECTRUM.with(|s| s.borrow_mut().detail = read());
        let (w, target) = (window.clone(), JsValue::from(select.clone()));
        dom::on_simple(&target, "change", move || {
            SPECTRUM.with(|s| s.borrow_mut().detail = read());
            if let Some(storage) = storage(&w) {
                let _ = storage.set_item(DETAIL_KEY, &select.value());
            }
        });
    } else {
        SPECTRUM.with(|s| s.borrow_mut().detail = DEFAULT_DETAIL);
    }
    SPECTRUM.with(|s| s.borrow_mut().window = Some(window.clone()));
}

/// Drop cached analyser and buffers (e.g., when AudioContext is recreated).
pub fn reset() {
    SPECTRUM.with_borrow_mut(|s| {
        s.source = None;
        s.drawn.clear();
        s.levels.clear();
        s.bins.clear();
    });
}

/// One frame; without an analyser the picture goes. Returns whether anything is left
/// to show or fade out.
pub fn draw(analyser: Option<&AnalyserNode>, playing: bool, dt_ms: f64) -> bool {
    SPECTRUM.with_borrow_mut(|s| {
        let Some(window) = s.window.clone() else { return false };
        if let Some(analyser) = analyser {
            return s.frame(&window, analyser, playing, dt_ms);
        }
        s.levels.clear();
        s.clear(&window, true);
        false
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const BIN: f64 = 48000.0 / 8192.0;

    fn levels(per_octave: f64, bins: &[f32]) -> Vec<f32> {
        let mut out = Vec::new();
        Bands::new(20.0, 20000.0, per_octave, BIN, bins.len()).read(bins, &mut out);
        out
    }

    #[test]
    fn noise_keeps_its_level_at_every_detail() {
        for per_octave in [3.0, 6.0, 12.0, 24.0] {
            let out = levels(per_octave, &[-60.0; 4096]);
            for (i, v) in out.iter().enumerate() {
                let octaves = i as f64 / (out.len() - 1) as f64 * 1000f64.log2() + 0.02f64.log2();
                assert!((*v as f64 - (-60.0 + 4.5 * octaves)).abs() < 0.01, "{per_octave} band {i}: {v}");
            }
        }
    }

    #[test]
    fn power_is_close_enough() {
        for i in 0..20000 {
            let db = -190.0 + i as f32 * 0.01;
            assert!((10.0 * power(db).log10() - db).abs() < 0.001, "{db} dB: {}", 10.0 * power(db).log10());
        }
        assert!(power(f32::NEG_INFINITY) < 1e-19);
    }

    #[test]
    fn silence_is_the_floor_and_a_tone_peaks_in_its_band() {
        assert!(levels(6.0, &[f32::NEG_INFINITY; 4096]).iter().all(|&v| v == FLOOR_DB));
        let mut bins = [-140.0; 4096];
        bins[(1000.0 / BIN).round() as usize] = 0.0;
        let out = levels(6.0, &bins);
        let peak = (0..out.len()).max_by(|&a, &b| out[a].total_cmp(&out[b])).unwrap();
        let f = 20.0 * 1000f64.powf(peak as f64 / (out.len() - 1) as f64);
        assert!((f / 1000.0).log2().abs() < 1.0 / 6.0, "peak at {f} Hz");
    }
}
