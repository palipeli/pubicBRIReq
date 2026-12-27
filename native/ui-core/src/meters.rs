//! Player-bar level meters: bars and dB readouts on one small canvas over
//! their (static) tracks and labels, so a meter frame changes no styles, no
//! text and no layout. `js/audio-engine.js` calls
//! `window.drawPlayerMeters(analyserL, analyserR, show, repaintText)` from the
//! meter tick; it returns the higher peak. `window.analyserPeak(analyser)` is
//! the Live tab's input level.

use wasm_bindgen::prelude::*;
use web_sys::{CanvasGradient, CanvasRenderingContext2d, HtmlCanvasElement, HtmlElement, Window};

use crate::{dom, graph_render as graph};

const FLOOR_DB: f64 = -60.0;
const COLOURS: [[&str; 3]; 2] = [["#34d399", "#67e8f9", "#fcd34d"], ["#34d399", "#fdba74", "#fb7185"]];

/// Peak (linear) to dBFS and to the filled share of the bar.
fn level(peak: f64) -> (f64, f64) {
    let db = if peak > 1e-6 { 20.0 * peak.log10() } else { -96.0 };
    (db, ((db - FLOOR_DB) / -FLOOR_DB).clamp(0.0, 1.0))
}

fn readout(db: f64) -> String {
    if db <= -90.0 { "-∞".into() } else { format!("{db:.1}") }
}

/// Highest absolute sample an analyser holds.
#[derive(Default)]
struct PeakReader {
    js: Option<js_sys::Float32Array>,
    samples: Vec<f32>,
}

impl PeakReader {
    fn read(&mut self, analyser: &JsValue) -> f64 {
        let size = dom::reflect_get(analyser, "fftSize").as_f64().unwrap_or(0.0) as u32;
        if self.js.as_ref().map(|b| b.length()) != Some(size) {
            self.js = Some(js_sys::Float32Array::new_with_length(size));
            self.samples.resize(size as usize, 0.0);
        }
        let Some(js) = &self.js else { return 0.0 };
        dom::call_method(analyser, "getFloatTimeDomainData", &[js.into()]);
        js.copy_to(&mut self.samples);
        peak(&self.samples)
    }
}

fn peak(samples: &[f32]) -> f64 {
    samples.iter().fold(0.0f32, |p, s| p.max(s.abs())) as f64
}

struct Row {
    left: f64,
    top: f64,
    width: f64,
    height: f64,
    fill: CanvasGradient,
}

struct Meters {
    canvas: HtmlCanvasElement,
    ctx: CanvasRenderingContext2d,
    /// What the layout below was measured for: window width, pixel ratio, theme.
    look: (f64, f64, bool),
    size: (f64, f64),
    rows: Vec<Row>,
    text: [String; 2],
    /// Filled device pixels and texts on the canvas.
    drawn: Option<([i32; 2], [String; 2])>,
}

impl Meters {
    fn new(window: &Window) -> Option<Meters> {
        let canvas: HtmlCanvasElement = dom::by_id(&window.document()?, "playerMeters")?.dyn_into().ok()?;
        let ctx = canvas.get_context("2d").ok()??.dyn_into().ok()?;
        let text = [readout(-96.0), readout(-96.0)];
        Some(Meters { canvas, ctx, look: (0.0, 0.0, false), size: (0.0, 0.0), rows: vec![], text, drawn: None })
    }

    /// False while the meters are not shown (small screens, blind test).
    fn measure(&mut self, window: &Window) -> bool {
        let inner = window.inner_width().ok().and_then(|w| w.as_f64()).unwrap_or(0.0);
        let look = (inner, window.device_pixel_ratio(), graph::is_light(window));
        if look == self.look {
            return true;
        }
        let Some(parent) = self.canvas.parent_element() else { return false };
        let area = self.canvas.get_bounding_client_rect();
        if area.width() == 0.0 {
            return false;
        }
        self.rows.clear();
        for (track, colours) in dom::elements(&parent.query_selector_all("[data-meter-track]").unwrap()).iter().zip(COLOURS) {
            // Inside the border.
            let Some(track) = track.dyn_ref::<HtmlElement>() else { continue };
            let r = track.get_bounding_client_rect();
            let fill = self.ctx.create_linear_gradient(0.0, 0.0, r.width() - 2.0, 0.0);
            for (at, colour) in [0.0, 0.5, 1.0].into_iter().zip(colours) {
                let _ = fill.add_color_stop(at, colour);
            }
            self.rows.push(Row {
                left: r.left() - area.left() + 1.0,
                top: r.top() - area.top() + 1.0,
                width: r.width() - 2.0,
                height: r.height() - 2.0,
                fill,
            });
        }
        self.size = (area.width(), area.height());
        self.canvas.set_width((area.width() * look.1).round() as u32);
        self.canvas.set_height((area.height() * look.1).round() as u32);
        if let Ok(Some(style)) = window.get_computed_style(&self.canvas) {
            let get = |key: &str| style.get_property_value(key).unwrap_or_default();
            self.ctx.set_font(&format!("{} {}", get("font-size"), get("font-family")));
            self.ctx.set_fill_style(&JsValue::from_str(&get("color")));
        }
        self.ctx.set_text_align("right");
        self.ctx.set_text_baseline("middle");
        self.look = look;
        self.drawn = None;
        true
    }

    fn frame(&mut self, window: &Window, peaks: [f64; 2], repaint_text: bool) {
        let levels = peaks.map(level);
        if repaint_text {
            self.text = levels.map(|(db, _)| readout(db));
        }
        if !self.measure(window) || self.rows.len() != 2 {
            return;
        }
        let ratio = self.look.1;
        let filled = [0, 1].map(|i| (levels[i].1 * self.rows[i].width * ratio).round() as i32);
        if self.drawn.as_ref().is_some_and(|(f, t)| *f == filled && *t == self.text) {
            return;
        }
        let ctx = &self.ctx;
        let _ = ctx.set_transform(ratio, 0.0, 0.0, ratio, 0.0, 0.0);
        // The texts, right of the bars, change less often.
        let bars = self.rows.iter().map(|r| r.left + r.width).fold(0.0, f64::max) + 1.0;
        ctx.clear_rect(0.0, 0.0, bars, self.size.1);
        if self.drawn.as_ref().is_none_or(|(_, t)| *t != self.text) {
            ctx.clear_rect(bars, 0.0, self.size.0 - bars, self.size.1);
            for (row, text) in self.rows.iter().zip(&self.text) {
                let _ = ctx.fill_text(text, self.size.0, row.top + row.height / 2.0 + 0.5);
            }
        }
        for (row, &pixels) in self.rows.iter().zip(&filled) {
            if pixels > 0 {
                // The gradient spans the filled part.
                let share = pixels as f64 / ratio / row.width;
                ctx.save();
                let _ = ctx.translate(row.left, row.top);
                let _ = ctx.scale(share, 1.0);
                ctx.set_fill_style(&row.fill);
                ctx.begin_path();
                let r = row.height / 2.0;
                let _ = ctx.round_rect_with_f64(0.0, 0.0, row.width, row.height, r);
                ctx.fill();
                ctx.restore();
            }
        }
        self.drawn = Some((filled, self.text.clone()));
    }
}

/// The ring of the Spatial menu icon, turned by the meter tick while the player
/// sounds: no timer or animation of its own, so no frame that was not due anyway.
struct Ring {
    style: web_sys::CssStyleDeclaration,
    still: Option<web_sys::MediaQueryList>,
    turn: f64,
    last: f64,
}

/// One turn. Slow enough that a step at 10 fps is under a pixel.
const TURN_MS: f64 = 8000.0;

/// Share of a turn after `ms` more; a gap (paused, tab hidden) does not make it jump.
fn turned(turn: f64, ms: f64) -> f64 {
    (turn + ms.clamp(0.0, 250.0) / TURN_MS).fract()
}

impl Ring {
    fn new(window: &Window) -> Option<Ring> {
        let ring = dom::by_id(&window.document()?, "spatialRing")?;
        let still = window.match_media("(prefers-reduced-motion: reduce)").ok().flatten();
        Some(Ring { style: ring.unchecked_ref::<HtmlElement>().style(), still, turn: 0.0, last: 0.0 })
    }

    fn step(&mut self, now: f64) {
        if self.still.as_ref().is_some_and(|q| q.matches()) {
            return;
        }
        self.turn = turned(self.turn, now - self.last);
        self.last = now;
        let _ = self.style.set_property("transform", &format!("rotate({:.1}deg)", self.turn * 360.0));
    }
}

pub fn init(window: &Window) {
    let win = dom::window_js(window);
    let mut reader = PeakReader::default();
    let peak_of = Closure::wrap(Box::new(move |analyser: JsValue| reader.read(&analyser)) as Box<dyn FnMut(JsValue) -> f64>);
    dom::reflect_set(&win, "analyserPeak", peak_of.as_ref());
    peak_of.forget();

    let mut meters = Meters::new(window);
    if let Some(m) = &mut meters {
        m.frame(window, [0.0; 2], true);
    }
    let (w, mut reader) = (window.clone(), PeakReader::default());
    let (mut ring, js) = (Ring::new(window), win.clone());
    let draw = Closure::wrap(Box::new(move |left: JsValue, right: JsValue, show: bool, repaint_text: bool| {
        let peaks = [reader.read(&left), reader.read(&right)];
        if let (true, Some(m)) = (show, &mut meters) {
            m.frame(&w, peaks, repaint_text);
        }
        if let (Some(ring), true) = (&mut ring, dom::bool_prop(&js, "__spatialPlaying")) {
            ring.step(js_sys::Date::now());
        }
        peaks[0].max(peaks[1])
    }) as Box<dyn FnMut(JsValue, JsValue, bool, bool) -> f64>);
    dom::reflect_set(&win, "drawPlayerMeters", draw.as_ref());
    draw.forget();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ring_turns_without_jumping() {
        assert!((turned(0.0, 100.0) - 0.0125).abs() < 1e-9);
        assert!((turned(0.99, 160.0) - 0.01).abs() < 1e-9);
        assert_eq!(turned(0.5, 1e12), turned(0.5, 250.0));
        assert_eq!(turned(0.5, -5.0), 0.5);
    }

    #[test]
    fn levels_and_readouts() {
        assert_eq!(level(1.0), (0.0, 1.0));
        assert_eq!(level(0.0), (-96.0, 0.0));
        assert!((level(0.0316227766).1 - 0.5).abs() < 1e-6);
        assert_eq!(peak(&[0.25, -0.75, 0.5]), 0.75);
        assert_eq!(readout(level(0.5).0), "-6.0");
        assert_eq!(readout(level(0.0).0), "-∞");
    }
}
