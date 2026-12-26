//! Room drawer preview of the room target, driver-to-ear filter, LF extension
//! response and crossover. The curves are the magnitude responses of the same
//! data synthesis convolves (`fetchAshEqFir`, `fetchAshLfBrir`), evaluated
//! directly at log-spaced frequencies and drawn as SVG.

use std::cell::RefCell;
use std::fmt::Write;
use std::rc::Rc;

use wasm_bindgen::{prelude::*, JsCast};
use wasm_bindgen_futures::{spawn_local, JsFuture};
use web_sys::{Document, Element, MutationObserver, MutationObserverInit, Window};

use crate::dom;

/// Sample rate of the ASH FIR datasets.
const FS: f64 = 44100.0;
const POINTS: usize = 160;
const F_MIN: f64 = 20.0;
const F_MAX: f64 = 20000.0;
const DB: f64 = 18.0;
const W: f64 = 320.0;
const H: f64 = 150.0;

pub fn freq(i: usize) -> f64 {
    F_MIN * (F_MAX / F_MIN).powf(i as f64 / (POINTS - 1) as f64)
}

/// |H(f)|^2 of an FIR, by rotating a phasor along the taps.
pub fn power(taps: &[f32], f: f64) -> f64 {
    let (sin, cos) = (-std::f64::consts::TAU * f / FS).sin_cos();
    let (mut re, mut im, mut c, mut s) = (0.0, 0.0, 1.0, 0.0);
    for &x in taps {
        re += x as f64 * c;
        im += x as f64 * s;
        (c, s) = (c * cos - s * sin, c * sin + s * cos);
    }
    re * re + im * im
}

/// |H(f)|^2 of a biquad [b0, b1, b2, a1, a2].
pub fn biquad_power(k: &[f64; 5], f: f64) -> f64 {
    let w = std::f64::consts::TAU * f / FS;
    let at = |a: f64, b: f64, c: f64| {
        let (re, im) = (a + b * w.cos() + c * (2.0 * w).cos(), b * w.sin() + c * (2.0 * w).sin());
        re * re + im * im
    };
    at(k[0], k[1], k[2]) / at(1.0, k[3], k[4])
}

fn db(p: f64) -> f64 {
    10.0 * p.max(1e-30).log10()
}

/// A curve in dB, shifted so that its mean over [lo, hi] Hz is 0.
pub fn normalised(mut curve: Vec<f64>, lo: f64, hi: f64) -> Vec<f64> {
    let band: Vec<f64> = (0..curve.len()).filter(|&i| (lo..=hi).contains(&freq(i))).map(|i| curve[i]).collect();
    let mean = band.iter().sum::<f64>() / band.len().max(1) as f64;
    for v in &mut curve {
        *v -= mean;
    }
    curve
}

fn x_of(f: f64) -> f64 {
    W * (f / F_MIN).ln() / (F_MAX / F_MIN).ln()
}

fn y_of(v: f64) -> f64 {
    H / 2.0 - v.clamp(-DB, DB) / DB * (H / 2.0 - 4.0)
}

fn path(svg: &mut String, class: &str, curve: &[f64], range: std::ops::RangeInclusive<f64>) {
    let mut d = String::new();
    for (i, &v) in curve.iter().enumerate() {
        let f = freq(i);
        if range.contains(&f) {
            let _ = write!(d, "{}{:.1} {:.1}", if d.is_empty() { 'M' } else { 'L' }, x_of(f), y_of(v));
        }
    }
    let _ = write!(svg, "<path class=\"{class}\" d=\"{d}\"/>");
}

/// The graph: grid, then whichever curves exist, then the crossover line.
pub fn draw(room: Option<&[f64]>, ear: Option<&[f64]>, lf: Option<&[f64]>, xover: f64) -> String {
    let mut svg = format!("<svg viewBox=\"0 0 {W} {}\" aria-hidden=\"true\">", H + 14.0);
    for f in [100.0, 1000.0, 10000.0] {
        let x = x_of(f);
        let label = if f < 1000.0 { "100".to_string() } else { format!("{}k", f / 1000.0) };
        let _ = write!(svg, "<path class=\"pv-grid\" d=\"M{x:.1} 0V{H}\"/><text x=\"{x:.1}\" y=\"{}\">{label}</text>", H + 11.0);
    }
    for v in [-12.0, 0.0, 12.0] {
        let y = y_of(v);
        let _ = write!(svg, "<path class=\"pv-grid\" d=\"M0 {y:.1}H{W}\"/><text class=\"pv-db\" x=\"2\" y=\"{:.1}\">{v:+}</text>", y - 2.0);
    }
    if let Some(curve) = room {
        path(&mut svg, "pv-room", curve, F_MIN..=F_MAX);
    }
    if let Some(curve) = ear {
        path(&mut svg, "pv-ear", curve, F_MIN..=F_MAX);
    }
    // Synthesis takes the LF response below the crossover only.
    let on = xover >= 8.0;
    if let Some(curve) = lf {
        let split = if on { xover.max(F_MIN) } else { F_MIN };
        path(&mut svg, "pv-lf", curve, F_MIN..=split);
        path(&mut svg, "pv-lf pv-unused", curve, split..=200.0);
    }
    if on && xover >= F_MIN {
        let x = x_of(xover);
        let _ = write!(svg, "<path class=\"pv-xover\" d=\"M{x:.1} 0V{H}\"/>");
    }
    svg.push_str("</svg>");
    svg
}

struct Preview {
    window: Window,
    doc: Document,
    host: Element,
    // (selection, curve) of the last computation, so each is evaluated once.
    room: RefCell<(String, Option<Vec<f64>>)>,
    ear: RefCell<(String, Option<Vec<f64>>)>,
    lf: RefCell<(String, Option<Vec<f64>>)>,
    drawn: RefCell<String>,
    busy: std::cell::Cell<bool>,
    again: std::cell::Cell<bool>,
}

impl Preview {
    fn value(&self, id: &str) -> String {
        dom::by_id(&self.doc, id)
            .map(|el| dom::str_prop(&dom::js_value_of(&el), "value"))
            .unwrap_or_default()
    }

    async fn call(&self, name: &str, args: &[JsValue]) -> Option<JsValue> {
        let v = dom::call_method(&dom::window_js(&self.window), name, args)?;
        match v.dyn_into::<js_sys::Promise>() {
            Ok(p) => JsFuture::from(p).await.ok(),
            Err(v) => Some(v),
        }
        .filter(|v| !v.is_null() && !v.is_undefined())
    }

    async fn fir(&self, kind: &str, key: &str) -> Option<Vec<f32>> {
        let row = self.call("fetchAshEqFir", &[kind.into(), key.into()]).await?;
        Some(js_sys::Float32Array::new(&row).to_vec())
    }

    /// The two room targets that are filters rather than datasets
    /// (as in js/ash-synthesis.js).
    async fn local_target(&self, key: &str) -> Option<Vec<f64>> {
        let shelves: [(&str, f64, f64, f64); 2] = match key {
            "bk1974" => [("ls", 120.0, 2.5, 0.707), ("hs", 4000.0, -2.0, 0.45)],
            "tilt1db" => [("ls", 250.0, 3.0, 0.45), ("hs", 4000.0, -3.0, 0.45)],
            _ => return None,
        };
        let mut curve = vec![0.0; POINTS];
        for (kind, f0, gain, q) in shelves {
            let c = self
                .call("computeBiquadCoeffs", &[kind.into(), f0.into(), gain.into(), q.into(), FS.into()])
                .await?;
            let k = ["b0", "b1", "b2", "a1", "a2"].map(|n| dom::reflect_get(&c, n).as_f64().unwrap_or(0.0));
            for (i, v) in curve.iter_mut().enumerate() {
                *v += db(biquad_power(&k, freq(i)));
            }
        }
        Some(curve)
    }

    async fn response(&self, kind: &str, key: &str) -> Option<Vec<f64>> {
        let curve = match kind {
            "room" if key == "bk1974" || key == "tilt1db" => self.local_target(key).await?,
            "lf" => {
                if key == "none" {
                    return None;
                }
                let ears = js_sys::Array::from(&self.call("fetchAshLfBrir", &[key.into()]).await?);
                let ears: Vec<Vec<f32>> = ears.iter().map(|c| js_sys::Float32Array::new(&c).to_vec()).collect();
                (0..POINTS)
                    .map(|i| {
                        if freq(i) > 200.0 {
                            return 0.0;
                        }
                        db(ears.iter().map(|c| power(c, freq(i))).sum::<f64>() / ears.len().max(1) as f64)
                    })
                    .collect()
            }
            _ => {
                let taps = self.fir(kind, key).await?;
                (0..POINTS).map(|i| db(power(&taps, freq(i)))).collect()
            }
        };
        // Levels are arbitrary: the LF response sits at 0 dB in the bass it
        // supplies, the filters at 0 dB around 1 kHz.
        Some(if kind == "lf" { normalised(curve, 30.0, 120.0) } else { normalised(curve, 800.0, 1250.0) })
    }

    async fn update(&self, slot: &RefCell<(String, Option<Vec<f64>>)>, kind: &str, key: String) {
        if slot.borrow().0 == key && slot.borrow().1.is_some() {
            return;
        }
        let curve = self.response(kind, &key).await;
        slot.replace((key, curve));
    }

    async fn refresh(&self) {
        self.update(&self.room, "room", self.value("ashRoomTargetSelect")).await;
        self.update(&self.ear, "pinna", self.value("ashDriverEarSelect")).await;
        self.update(&self.lf, "lf", self.value("ashLfExtSelect")).await;
        let xover: f64 = self.value("ashLfXoverSlider").parse().unwrap_or(0.0);
        let svg = draw(
            self.room.borrow().1.as_deref(),
            self.ear.borrow().1.as_deref(),
            self.lf.borrow().1.as_deref(),
            xover,
        );
        if self.drawn.replace(svg.clone()) != svg {
            self.host.set_inner_html(&svg);
        }
        if let Some(el) = dom::by_id(&self.doc, "previewXover") {
            let text = if xover >= 8.0 { format!("Crossover {xover} Hz") } else { "Crossover off".to_string() };
            el.set_text_content(Some(&text));
        }
    }

    /// Redraw if the preview is on screen (datasets load only then). Changes
    /// that arrive while one is loading run once more afterwards.
    fn schedule(self: &Rc<Self>) {
        if self.host.client_width() == 0 {
            return;
        }
        if self.busy.replace(true) {
            self.again.set(true);
            return;
        }
        let me = self.clone();
        spawn_local(async move {
            loop {
                me.again.set(false);
                me.refresh().await;
                if !me.again.get() {
                    break;
                }
            }
            me.busy.set(false);
        });
    }
}

pub fn init(window: &Window) {
    let Some(doc) = window.document() else { return };
    let Some(host) = dom::by_id(&doc, "roomPreview") else { return };
    let preview = Rc::new(Preview {
        window: window.clone(),
        doc: doc.clone(),
        host,
        room: Default::default(),
        ear: Default::default(),
        lf: Default::default(),
        drawn: Default::default(),
        busy: Default::default(),
        again: Default::default(),
    });
    let js_doc = dom::document_js(&doc);
    for kind in ["change", "input"] {
        let p = preview.clone();
        dom::on_simple(&js_doc, kind, move || p.schedule());
    }
    // Opening the drawer, and room changes that move the auto crossover.
    let p = preview.clone();
    let observer = Closure::<dyn FnMut()>::new(move || p.schedule());
    if let Ok(watch) = MutationObserver::new(observer.as_ref().unchecked_ref()) {
        let options = MutationObserverInit::new();
        options.set_attributes(true);
        options.set_child_list(true);
        options.set_character_data(true);
        options.set_subtree(true);
        for id in ["ashLfXoverVal", "ashRoomTargetSelect"] {
            if let Some(el) = dom::by_id(&doc, id) {
                let _ = watch.observe_with_options(&el, &options);
            }
        }
        let visibility = MutationObserverInit::new();
        visibility.set_attributes(true);
        visibility.set_subtree(true);
        visibility.set_attribute_filter(&js_sys::Array::of1(&"hidden".into()));
        if let Some(el) = dom::by_id(&doc, "sideDrawer") {
            let _ = watch.observe_with_options(&el, &visibility);
        }
    }
    observer.forget();
    preview.schedule();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn responses() {
        // An impulse is flat; [1, 1] is +6.02 dB at DC and null at Nyquist.
        assert!((power(&[1.0], 1234.0) - 1.0).abs() < 1e-12);
        assert!((db(power(&[1.0, 1.0], 0.0)) - 6.0206).abs() < 1e-3);
        assert!(power(&[1.0, 1.0], FS / 2.0) < 1e-20);
        assert!((biquad_power(&[2.0, 0.0, 0.0, 0.0, 0.0], 500.0) - 4.0).abs() < 1e-12);
        let flat = normalised(vec![3.0; POINTS], 800.0, 1250.0);
        assert!(flat.iter().all(|v| v.abs() < 1e-12));
    }

    #[test]
    fn crossover_splits_the_lf_curve() {
        let lf = vec![0.0; POINTS];
        assert!(draw(None, None, Some(&lf), 100.0).contains("pv-xover"));
        assert!(!draw(None, None, Some(&lf), 0.0).contains("pv-xover"));
    }
}
