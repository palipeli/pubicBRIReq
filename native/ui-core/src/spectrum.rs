//! Playback spectrum of the graph, on a canvas of its own over it: a new
//! spectrum never redraws the graph. `js/audio-engine.js` calls
//! `window.drawPlaybackSpectrum(analyser, playing, dtMs)` from the meter tick
//! (one display rate, one page redraw for both) and with no analyser to clear it.

use std::cell::RefCell;

use wasm_bindgen::prelude::*;
use web_sys::{CanvasGradient, CanvasRenderingContext2d, HtmlCanvasElement, HtmlSelectElement, Window};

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

/// Power of a level in dB, within 0.001 dB: `powf` for every bin took more time
/// than the FFT and the drawing together.
fn power(db: f32) -> f32 {
    let x = db.max(-200.0) * (std::f32::consts::LOG2_10 / 10.0);
    let whole = x.floor();
    let f = x - whole;
    let mantissa = 1.0 + f * (0.695_976_1 + f * (0.224_940_4 + f * 0.079_083_5));
    mantissa * f32::from_bits(((whole as i32 + 127) << 23) as u32)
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
                None => bins[lo..=hi].iter().map(|&db| power(db)).sum::<f32>() / (hi - lo + 1) as f32,
            };
            (10.0 * mean.log10() + tilt).max(FLOOR_DB)
        }));
    }
}

#[derive(Default)]
struct Spectrum {
    detail: f64,
    /// What `bands` was made for: view, detail, bin width, bins.
    key: [f64; 5],
    bands: Option<Bands>,
    bins_js: Option<js_sys::Float32Array>,
    bins: Vec<f32>,
    levels: Vec<f32>,
    drawn: Vec<f32>,
    drawn_size: (f64, f64, bool),
    visible: bool,
    allocated: bool,
    target: Option<(HtmlCanvasElement, CanvasRenderingContext2d)>,
    /// The fill, for the plot height and theme it was made for.
    fill: Option<(CanvasGradient, f64, bool)>,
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
    fn frame(&mut self, window: &Window, analyser: &JsValue, playing: bool, dt_ms: f64) -> bool {
        if playing {
            self.read(window, analyser, dt_ms);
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

    fn read(&mut self, window: &Window, analyser: &JsValue, dt_ms: f64) {
        let num = |key: &str| dom::reflect_get(analyser, key).as_f64().unwrap_or(0.0);
        let count = num("frequencyBinCount") as u32;
        let rate = dom::reflect_get(&dom::reflect_get(analyser, "context"), "sampleRate").as_f64().unwrap_or(48000.0);
        if count == 0 {
            return;
        }
        let bins_js = match &self.bins_js {
            Some(b) if b.length() == count => b.clone(),
            _ => self.bins_js.insert(js_sys::Float32Array::new_with_length(count)).clone(),
        };
        // The analyser smooths once per read, so scale it to the frame time.
        dom::reflect_set(analyser, "smoothingTimeConstant", &(-dt_ms / SMOOTHING_MS).exp().into());
        dom::call_method(analyser, "getFloatFrequencyData", &[bins_js.clone().into()]);
        self.bins.resize(count as usize, 0.0);
        bins_js.copy_to(&mut self.bins);

        let (f_min, f_max) = graph::freq_range(window);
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
        // One pixel per CSS pixel: a soft shape needs no Retina resolution, and
        // it is a quarter of the pixels to paint and keep.
        if canvas.width() != width as u32 || canvas.height() != height as u32 {
            canvas.set_width(width as u32);
            canvas.set_height(height as u32);
        } else {
            ctx.clear_rect(0.0, 0.0, width, height);
        }
        let (left, top) = (graph::PAD_LEFT, graph::PAD_TOP);
        let plot_w = (width - left - graph::PAD_RIGHT).max(50.0);
        let plot_h = (height - top - graph::PAD_BOTTOM).max(50.0);
        let bottom = top + plot_h;
        let step = plot_w / (self.levels.len().max(2) - 1) as f64;
        let y = |db: f32| {
            bottom - ((db as f64 - FLOOR_DB as f64) / (TOP_DB - FLOOR_DB as f64)).clamp(0.0, 1.0) * plot_h
        };
        let contour = || {
            // Through the middles between bands, bent by the bands themselves.
            for (i, pair) in self.levels.windows(2).enumerate() {
                let x = left + i as f64 * step;
                ctx.quadratic_curve_to(x, y(pair[0]), x + step / 2.0, (y(pair[0]) + y(pair[1])) / 2.0);
            }
            ctx.line_to(left + plot_w, y(*self.levels.last().unwrap_or(&FLOOR_DB)));
        };
        let (fill, stroke) = graph::spectrum_colours(is_light);
        ctx.begin_path();
        ctx.move_to(left, bottom);
        ctx.line_to(left, y(self.levels[0]));
        contour();
        ctx.line_to(left + plot_w, bottom);
        ctx.close_path();
        if !matches!(&self.fill, Some((_, b, l)) if *b == bottom && *l == is_light) {
            let gradient = ctx.create_linear_gradient(0.0, top, 0.0, bottom);
            for (at, colour) in [0.0, 0.55, 1.0].into_iter().zip(fill) {
                let _ = gradient.add_color_stop(at, colour);
            }
            self.fill = Some((gradient, bottom, is_light));
        }
        if let Some((gradient, ..)) = &self.fill {
            ctx.set_fill_style(gradient);
        }
        ctx.fill();
        ctx.begin_path();
        ctx.move_to(left, y(self.levels[0]));
        contour();
        ctx.set_stroke_style(&JsValue::from_str(stroke));
        ctx.set_line_width(1.1);
        ctx.stroke();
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
    let w = window.clone();
    let draw = Closure::wrap(Box::new(move |analyser: JsValue, playing: bool, dt_ms: f64| {
        SPECTRUM.with(|s| {
            let mut s = s.borrow_mut();
            if analyser.is_object() {
                s.frame(&w, &analyser, playing, dt_ms)
            } else {
                s.levels.clear();
                s.clear(&w, true);
                false
            }
        })
    }) as Box<dyn FnMut(JsValue, bool, f64) -> bool>);
    dom::reflect_set(&dom::window_js(window), "drawPlaybackSpectrum", draw.as_ref());
    draw.forget();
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
