//! Player-bar level meters: bars and dB readouts on one small canvas over
//! their (static) tracks and labels, so a meter frame changes no styles, no
//! text and no layout. The meter tick in `app/engine.rs` calls `draw`.

use std::cell::RefCell;
use std::f64::consts::TAU;

use wasm_bindgen::prelude::*;
use web_sys::{AnalyserNode, CanvasGradient, CanvasRenderingContext2d, HtmlCanvasElement, HtmlElement, Window};

use crate::{app::{quick, simd}, dom, graph_render as graph};

const FLOOR_DB: f64 = -60.0;
const COLOURS: [[&str; 3]; 2] = [["#34d399", "#67e8f9", "#fcd34d"], ["#34d399", "#fdba74", "#fb7185"]];

/// Peak (linear) to dBFS and to the filled share of the bar.
fn level(peak: f64) -> (f64, f64) {
    let db = if peak > 1e-6 { 20.0 * peak.log10() } else { -96.0 };
    (db, ((db - FLOOR_DB) / -FLOOR_DB).clamp(0.0, 1.0))
}

/// Quantized dB in tenths (i32::MIN for -∞) so steady-state frames allocate no Strings.
fn db_tenths(db: f64) -> i32 {
    if db <= -90.0 { i32::MIN } else { (db * 10.0).round() as i32 }
}

fn format_tenths(t: i32) -> String {
    if t == i32::MIN {
        "-∞".into()
    } else {
        format!("{:.1}", f64::from(t) / 10.0)
    }
}

#[cfg(test)]
fn readout(db: f64) -> String {
    format_tenths(db_tenths(db))
}

/// Highest absolute sample an analyser holds.
#[derive(Default)]
struct PeakReader(Vec<f32>);

impl PeakReader {
    fn read(&mut self, analyser: &AnalyserNode) -> f64 {
        self.0.resize(analyser.fft_size() as usize, 0.0);
        analyser.get_float_time_domain_data(&mut self.0);
        f64::from(simd::peak(&self.0))
    }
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
    /// Set by `window` resize so steady-state frames avoid querying `inner_width()`.
    dirty: bool,
    size: (f64, f64),
    bars_right: f64,
    text_style: JsValue,
    rows: Vec<Row>,
    tenths: [i32; 2],
    /// Filled device pixels and quantized dB tenths on the canvas.
    drawn: Option<([i32; 2], [i32; 2])>,
}

impl Meters {
    fn new(window: &Window) -> Option<Meters> {
        let canvas: HtmlCanvasElement = dom::by_id(&window.document()?, "playerMeters")?.dyn_into().ok()?;
        let ctx = canvas.get_context("2d").ok()??.dyn_into().ok()?;
        let tenths = [i32::MIN, i32::MIN];
        Some(Meters {
            canvas,
            ctx,
            look: (0.0, 0.0, false),
            dirty: true,
            size: (0.0, 0.0),
            bars_right: 0.0,
            text_style: JsValue::from_str("#cbd5e1"),
            rows: vec![],
            tenths,
            drawn: None,
        })
    }

    /// False while the meters are not shown (small screens, blind test).
    fn measure(&mut self, window: &Window) -> bool {
        let light = graph::is_light(window);
        if !self.dirty && self.look.2 == light && self.rows.len() == 2 {
            return true;
        }
        let inner = window.inner_width().ok().and_then(|w| w.as_f64()).unwrap_or(0.0);
        let look = (inner, window.device_pixel_ratio(), light);
        if look == self.look && self.rows.len() == 2 {
            self.dirty = false;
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
            let left = r.left() - area.left() + 1.0;
            let width = r.width() - 2.0;
            let fill = self.ctx.create_linear_gradient(left, 0.0, left + width, 0.0);
            for (at, colour) in [0.0, 0.5, 1.0].into_iter().zip(colours) {
                let _ = fill.add_color_stop(at, colour);
            }
            self.rows.push(Row {
                left,
                top: r.top() - area.top() + 1.0,
                width,
                height: r.height() - 2.0,
                fill,
            });
        }
        self.size = (area.width(), area.height());
        self.bars_right = self.rows.iter().map(|r| r.left + r.width).fold(0.0, f64::max) + 1.0;
        self.canvas.set_width((area.width() * look.1).round() as u32);
        self.canvas.set_height((area.height() * look.1).round() as u32);
        let _ = self.ctx.set_transform(look.1, 0.0, 0.0, look.1, 0.0, 0.0);
        if let Ok(Some(style)) = window.get_computed_style(&self.canvas) {
            let get = |key: &str| style.get_property_value(key).unwrap_or_default();
            self.ctx.set_font(&format!("{} {}", get("font-size"), get("font-family")));
            self.text_style = JsValue::from_str(&get("color"));
            self.ctx.set_fill_style(&self.text_style);
        }
        self.ctx.set_text_align("right");
        self.ctx.set_text_baseline("middle");
        self.look = look;
        self.dirty = false;
        self.drawn = None;
        true
    }

    fn frame(&mut self, window: &Window, peaks: [f64; 2], repaint_text: bool) {
        let levels = peaks.map(level);
        if repaint_text {
            self.tenths = levels.map(|(db, _)| db_tenths(db));
        }
        if !self.measure(window) || self.rows.len() != 2 {
            return;
        }
        let filled = [0, 1].map(|i| (levels[i].1 * self.rows[i].width).round() as i32);
        if self.drawn.is_some_and(|(f, t)| f == filled && t == self.tenths) {
            return;
        }
        let ctx = &self.ctx;
        // The texts, right of the bars, change less often.
        let bars = self.bars_right;
        ctx.clear_rect(0.0, 0.0, bars, self.size.1);
        if self.drawn.is_none_or(|(_, t)| t != self.tenths) {
            ctx.clear_rect(bars, 0.0, self.size.0 - bars, self.size.1);
            ctx.set_fill_style(&self.text_style);
            for (row, &t) in self.rows.iter().zip(&self.tenths) {
                let text = format_tenths(t);
                let _ = ctx.fill_text(&text, self.size.0, row.top + row.height / 2.0 + 0.5);
            }
        }
        for (row, &pixels) in self.rows.iter().zip(&filled) {
            if pixels > 0 {
                // Direct bar draw with pre-positioned gradient (avoids save/translate/scale/restore per bar).
                let fill_w = (pixels as f64).min(row.width);
                let r = (row.height / 2.0).min(fill_w / 2.0);
                ctx.set_fill_style(&row.fill);
                ctx.begin_path();
                let _ = ctx.round_rect_with_f64(row.left, row.top, fill_w, row.height, r);
                ctx.fill();
            }
        }
        self.drawn = Some((filled, self.tenths));
    }
}

/// The ring of the Spatial menu icon, turned by the meter tick while the player
/// sounds: no timer or animation of its own, so no frame that was not due anyway.
/// It turns as a picture on a canvas, because Chrome rebuilds the layers of the whole
/// page for every rotated element (9 ms with the EQ drawer open). The SVG takes over
/// at rest.
struct Ring {
    svg: web_sys::CssStyleDeclaration,
    canvas: HtmlCanvasElement,
    ctx: CanvasRenderingContext2d,
    /// Live: the icon's colour now.
    style: web_sys::CssStyleDeclaration,
    /// Window width, pixel ratio and theme the canvas was sized/coloured for.
    look: (f64, f64, bool),
    dirty: bool,
    colour: JsValue,
    turning: bool,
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
        let doc = window.document()?;
        let svg = dom::by_id(&doc, "spatialRing")?.unchecked_ref::<HtmlElement>().style();
        let canvas: HtmlCanvasElement = dom::by_id(&doc, "spatialRingTurning")?.dyn_into().ok()?;
        let ctx = canvas.get_context("2d").ok()??.dyn_into().ok()?;
        let style = window.get_computed_style(&canvas).ok()??;
        let still = window.match_media("(prefers-reduced-motion: reduce)").ok().flatten();
        Some(Ring {
            svg,
            canvas,
            ctx,
            style,
            look: (0.0, 0.0, false),
            dirty: true,
            colour: JsValue::from_str("#ffffff"),
            turning: false,
            still,
            turn: 0.0,
            last: 0.0,
        })
    }

    fn step(&mut self, window: &Window, now: f64) {
        if self.still.as_ref().is_some_and(|q| q.matches()) {
            return self.rest();
        }
        self.turn = turned(self.turn, now - self.last);
        self.last = now;
        if !self.turning {
            self.turning = true;
            self.dirty = true;
            let _ = self.canvas.style().set_property("display", "block");
            let _ = self.svg.set_property("visibility", "hidden");
        }
        self.draw(window);
    }

    /// The path and the dot of `#spatialRing`, 24 units wide.
    fn draw(&mut self, window: &Window) {
        let light = graph::is_light(window);
        if self.dirty || self.look.2 != light {
            let look = (window.inner_width().ok().and_then(|w| w.as_f64()).unwrap_or(0.0), window.device_pixel_ratio(), light);
            if self.look.0 != look.0 || self.look.1 != look.1 || self.canvas.width() == 0 {
                let side = (f64::from(self.canvas.client_width()) * look.1).round() as u32;
                self.canvas.set_width(side);
                self.canvas.set_height(side);
            }
            let c = self.style.get_property_value("color").unwrap_or_default();
            self.colour = JsValue::from_str(&c);
            self.ctx.set_stroke_style(&self.colour);
            self.ctx.set_fill_style(&self.colour);
            self.ctx.set_line_width(2.2);
            self.ctx.set_line_cap("round");
            self.look = look;
            self.dirty = false;
        }
        let ctx = &self.ctx;
        let scale = f64::from(self.canvas.width()) / 24.0;
        let _ = ctx.set_transform(scale, 0.0, 0.0, scale, 0.0, 0.0);
        ctx.clear_rect(0.0, 0.0, 24.0, 24.0);
        let _ = ctx.translate(12.0, 12.0);
        let _ = ctx.rotate(self.turn * TAU);
        ctx.begin_path();
        let _ = ctx.arc(0.0, 0.0, 9.0, (-2.3f64).atan2(8.7), (-8.7f64).atan2(2.3) + TAU);
        ctx.stroke();
        ctx.begin_path();
        let _ = ctx.arc(6.4, -6.4, 2.3, 0.0, TAU);
        ctx.fill();
    }

    /// The SVG where the canvas stopped; the canvas gives its memory back.
    fn rest(&mut self) {
        if !std::mem::take(&mut self.turning) {
            return;
        }
        let _ = self.svg.set_property("transform", &format!("rotate({:.1}deg)", self.turn * 360.0));
        let _ = self.svg.remove_property("visibility");
        let _ = self.canvas.style().remove_property("display");
        self.canvas.set_width(0);
        self.canvas.set_height(0);
    }
}

struct Panel {
    window: Window,
    meters: Option<Meters>,
    ring: Option<Ring>,
    reader: PeakReader,
}

thread_local!(static PANEL: RefCell<Option<Panel>> = const { RefCell::new(None) });

/// One frame of the player bar's meters; returns the higher peak.
pub fn draw(analysers: [Option<&AnalyserNode>; 2], show: bool, repaint_text: bool) -> f64 {
    PANEL.with_borrow_mut(|p| {
        let Some(p) = p else { return 0.0 };
        let peaks = analysers.map(|a| a.map_or(0.0, |a| p.reader.read(a)));
        if let (true, Some(m)) = (show, &mut p.meters) {
            m.frame(&p.window, peaks, repaint_text);
        }
        peaks[0].max(peaks[1])
    })
}

/// The Spatial menu icon, at every meter tick; it turns only in view.
pub fn turn_icon(hidden: bool) {
    PANEL.with_borrow_mut(|p| {
        let Some(Panel { window, ring: Some(ring), .. }) = p else { return };
        match quick::spatial_playing() {
            true if hidden => ring.rest(),
            true => ring.step(window, js_sys::Date::now()),
            false => ring.rest(),
        }
    });
}

/// Release canvas backing stores while the tab is hidden; the next visible frame re-measures.
pub fn on_hidden() {
    PANEL.with_borrow_mut(|p| {
        let Some(p) = p.as_mut() else { return };
        if let Some(ring) = p.ring.as_mut() {
            ring.rest();
        }
        if let Some(m) = p.meters.as_mut() {
            m.canvas.set_width(0);
            m.canvas.set_height(0);
            m.dirty = true;
            m.drawn = None;
            m.rows.clear();
        }
    });
}

/// The input level of the Live tab.
pub fn peak(analyser: &AnalyserNode) -> f64 {
    PANEL.with_borrow_mut(|p| p.as_mut().map_or(0.0, |p| p.reader.read(analyser)))
}

pub fn init(window: &Window) {
    let mut meters = Meters::new(window);
    if let Some(m) = &mut meters {
        m.frame(window, [0.0; 2], true);
    }
    PANEL.set(Some(Panel { window: window.clone(), meters, ring: Ring::new(window), reader: PeakReader::default() }));
    dom::on_simple(&dom::window_js(window), "resize", || {
        PANEL.with_borrow_mut(|p| {
            if let Some(p) = p.as_mut() {
                if let Some(m) = p.meters.as_mut() {
                    m.dirty = true;
                }
                if let Some(r) = p.ring.as_mut() {
                    r.dirty = true;
                }
            }
        });
    });
    // For the console and the tests.
    let read = Closure::wrap(Box::new(|analyser: AnalyserNode| peak(&analyser)) as Box<dyn FnMut(AnalyserNode) -> f64>);
    dom::reflect_set(&dom::window_js(window), "analyserPeak", read.as_ref());
    read.forget();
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
        
        assert_eq!(readout(level(0.5).0), "-6.0");
        assert_eq!(readout(level(0.0).0), "-∞");
    }
}
