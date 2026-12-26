//! Graph rasterizer ported 1:1 from `js/graph-rendering.js` (R7):
//! static bg layer cache, curves-layer cache, live-FFT fill, target
//! bounds band, polylines, focus-band preview, handles/badge, hover
//! crosshair, border, watermark. Registered as `window.renderCanvas`
//! (overwrites the former JS global). Screen-space point math uses the
//! app-core graph geometry formulas (pad/plot clamps identical).
//! The size ResizeObserver + hidden-tab cache drop live here too.

use std::cell::RefCell;

use wasm_bindgen::prelude::*;
use web_sys::{
    CanvasRenderingContext2d, Element, HtmlCanvasElement, HtmlElement, Path2d, Window,
};

use crate::{dom, peq};

const PAD_TOP: f64 = 28.0;
const PAD_RIGHT: f64 = 20.0;
const PAD_BOTTOM: f64 = 36.0;
const PAD_LEFT: f64 = 54.0;

#[derive(Clone)]
struct Palette {
    bg: [&'static str; 3],
    zone_bg: [&'static str; 4],
    zone_fg: [&'static str; 4],
    grid_major: &'static str,
    grid_minor: &'static str,
    zero_line: &'static str,
    axis_text: &'static str,
    border: &'static str,
    bounds_fill: &'static str,
    bounds_stroke: &'static str,
    target: &'static str,
    live: [&'static str; 3],
    live_stroke: &'static str,
    brir_ll: &'static str,
    brir_rr: &'static str,
    brir_lr: &'static str,
    brir_rl: &'static str,
    surr_avg: &'static str,
    base: &'static str,
    pre_apo: &'static str,
    net_l: &'static str,
    net_r: &'static str,
    final_l_glow: &'static str,
    final_l: &'static str,
    final_r_glow: &'static str,
    final_r: &'static str,
    band_fill: &'static str,
    band_stroke: &'static str,
    badge_bg: &'static str,
    badge_stroke: &'static str,
    badge_text: &'static str,
    hover_line: &'static str,
    dot_l: &'static str,
    dot_r: &'static str,
}

/// Node colour: the hue says the filter type, the shade says Q. Sharper filters
/// stand out more: lighter on the dark graph, deeper on the light one.
fn node_colour(filter: &str, q: f64, is_light: bool) -> String {
    let (hue, sat) = match filter {
        "ls" => (200, 85),
        "hs" => (28, 90),
        "lp" => (150, 65),
        "hp" => (335, 80),
        "bp" => (50, 90),
        "no" => (0, 80),
        "ap" => (215, 20),
        _ => (270, 80), // peak
    };
    // 0 at Q 0.3 and below, 1 at Q 10 and above, logarithmic between.
    let t = ((q.max(0.3).ln() - 0.3f64.ln()) / (10f64.ln() - 0.3f64.ln())).clamp(0.0, 1.0);
    let light = if is_light { 46.0 - 22.0 * t } else { 52.0 + 32.0 * t };
    format!("hsl({hue}, {sat}%, {light:.0}%)")
}

fn palette(is_light: bool) -> Palette {
    if is_light {
        Palette {
            bg: ["#ffffff", "#f8fafc", "#eef2f6"],
            zone_bg: ["rgba(2, 132, 199, 0.10)", "rgba(100, 116, 139, 0.10)", "rgba(234, 88, 12, 0.10)", "rgba(219, 39, 119, 0.08)"],
            zone_fg: ["#0369a1", "#475569", "#c2410c", "#be185d"],
            grid_major: "rgba(100, 116, 139, 0.30)",
            grid_minor: "rgba(100, 116, 139, 0.13)",
            zero_line: "rgba(71, 85, 105, 0.5)",
            axis_text: "#475569",
            border: "rgba(15, 23, 42, 0.28)",
            bounds_fill: "rgba(16, 185, 129, 0.16)",
            bounds_stroke: "rgba(5, 150, 105, 0.5)",
            target: "rgba(5, 150, 105, 0.95)",
            live: ["rgba(2, 132, 199, 0.20)", "rgba(2, 132, 199, 0.08)", "rgba(2, 132, 199, 0.02)"],
            live_stroke: "rgba(100, 116, 139, 0.4)",
            brir_ll: "rgba(219, 39, 119, 0.75)",
            brir_rr: "rgba(225, 29, 72, 0.75)",
            brir_lr: "rgba(147, 51, 234, 0.6)",
            brir_rl: "rgba(79, 70, 229, 0.6)",
            surr_avg: "rgba(190, 24, 93, 0.95)",
            base: "rgba(100, 116, 139, 0.9)",
            pre_apo: "rgba(217, 119, 6, 0.95)",
            net_l: "rgba(147, 51, 234, 0.95)",
            net_r: "rgba(192, 38, 211, 0.95)",
            final_l_glow: "rgba(2, 132, 199, 0.18)",
            final_l: "#0284c7",
            final_r_glow: "rgba(234, 88, 12, 0.18)",
            final_r: "#ea580c",
            band_fill: "rgba(147, 51, 234, 0.15)",
            band_stroke: "rgba(147, 51, 234, 0.85)",
            badge_bg: "rgba(255, 255, 255, 0.97)",
            badge_stroke: "rgba(147, 51, 234, 0.8)",
            badge_text: "#581c87",
            hover_line: "rgba(71, 85, 105, 0.45)",
            dot_l: "#0891b2",
            dot_r: "#ea580c",
        }
    } else {
        Palette {
            bg: ["#0a1224", "#050916", "#03060f"],
            zone_bg: ["rgba(56, 189, 248, 0.08)", "rgba(148, 163, 184, 0.07)", "rgba(251, 146, 60, 0.11)", "rgba(244, 114, 182, 0.08)"],
            zone_fg: ["#7dd3fc", "#cbd5e1", "#fdba74", "#f9a8d4"],
            grid_major: "rgba(148, 163, 184, 0.22)",
            grid_minor: "rgba(148, 163, 184, 0.08)",
            zero_line: "rgba(226, 232, 240, 0.35)",
            axis_text: "#94a3b8",
            border: "rgba(255, 255, 255, 0.16)",
            bounds_fill: "rgba(52, 211, 153, 0.20)",
            bounds_stroke: "rgba(52, 211, 153, 0.45)",
            target: "rgba(52, 211, 153, 0.85)",
            live: ["rgba(125, 211, 252, 0.14)", "rgba(125, 211, 252, 0.06)", "rgba(125, 211, 252, 0.01)"],
            live_stroke: "rgba(148, 163, 184, 0.24)",
            brir_ll: "rgba(244, 114, 182, 0.65)",
            brir_rr: "rgba(251, 113, 133, 0.65)",
            brir_lr: "rgba(192, 132, 252, 0.45)",
            brir_rl: "rgba(129, 140, 248, 0.45)",
            surr_avg: "rgba(244, 114, 182, 0.95)",
            base: "rgba(148, 163, 184, 0.75)",
            pre_apo: "rgba(251, 191, 36, 0.85)",
            net_l: "rgba(192, 132, 252, 0.85)",
            net_r: "rgba(232, 121, 249, 0.85)",
            final_l_glow: "rgba(56, 189, 248, 0.24)",
            final_l: "#38bdf8",
            final_r_glow: "rgba(251, 146, 60, 0.24)",
            final_r: "#fb923c",
            band_fill: "rgba(192, 132, 252, 0.16)",
            band_stroke: "rgba(216, 180, 254, 0.75)",
            badge_bg: "rgba(15, 23, 42, 0.94)",
            badge_stroke: "rgba(192, 132, 252, 0.75)",
            badge_text: "#f3e8ff",
            hover_line: "rgba(226, 232, 240, 0.4)",
            dot_l: "#22d3ee",
            dot_r: "#fb923c",
        }
    }
}

thread_local! {
    static BG_CACHE: RefCell<Option<(String, Element)>> = const { RefCell::new(None) };
    static CURVES_CACHE: RefCell<Option<(String, JsValue, Element)>> = const { RefCell::new(None) };
    static SIZE_CACHE: RefCell<Option<(JsValue, f64, f64)>> = const { RefCell::new(None) };
    static OBSERVER: RefCell<Option<(JsValue, JsValue)>> = const { RefCell::new(None) };
    static OBSERVER_RAF: RefCell<bool> = const { RefCell::new(false) };
    static HIDDEN_ARMED: RefCell<bool> = const { RefCell::new(false) };
    static WM_TEXT_W: RefCell<Option<(f64, f64)>> = const { RefCell::new(None) };
    static WM_Y: RefCell<Option<(f64, bool, f64)>> = const { RefCell::new(None) };
    static LOG_GRID: RefCell<Option<(JsValue, Vec<f64>)>> = const { RefCell::new(None) };
}

fn bridge(window: &Window) -> JsValue {
    dom::reflect_get(&dom::window_js(window), "__peqBridge")
}

fn call_bridge(window: &Window, name: &str, args: &[JsValue]) -> Option<JsValue> {
    let b = bridge(window);
    if b.is_null() || b.is_undefined() {
        return None;
    }
    dom::call_method(&b, name, args)
}

fn state_val(window: &Window, key: &str) -> JsValue {
    call_bridge(window, "getStateValue", &[JsValue::from_str(key)]).unwrap_or(JsValue::UNDEFINED)
}

fn state_num(window: &Window, key: &str, def: f64) -> f64 {
    state_val(window, key).as_f64().unwrap_or(def)
}

fn js_truthy(v: &JsValue) -> bool {
    if v.is_null() || v.is_undefined() {
        return false;
    }
    if let Some(b) = v.as_bool() {
        return b;
    }
    if let Some(n) = v.as_f64() {
        return n != 0.0 && !n.is_nan();
    }
    if let Some(s) = v.as_string() {
        return !s.is_empty();
    }
    true
}

fn to_vec_f64(v: &JsValue) -> Vec<f64> {
    match v.clone().dyn_into::<js_sys::Float64Array>() {
        Ok(a) => a.to_vec(),
        Err(_) => Vec::new(),
    }
}

fn get_log_grid(window: &Window) -> Vec<f64> {
    let grid = call_bridge(window, "getFreqGrid", &[]).unwrap_or(JsValue::NULL);
    let hit = LOG_GRID.with(|c| {
        let c = c.borrow();
        match &*c {
            Some((g, logs)) if g == &grid => Some(logs.clone()),
            _ => None,
        }
    });
    if let Some(logs) = hit {
        return logs;
    }
    let freqs = to_vec_f64(&grid);
    let logs: Vec<f64> = freqs.iter().map(|f| f.log10()).collect();
    LOG_GRID.with(|c| *c.borrow_mut() = Some((grid, logs.clone())));
    logs
}

struct Geom {
    width: f64,
    height: f64,
    plot_w: f64,
    plot_h: f64,
    f_min: f64,
    f_max: f64,
    y_min: f64,
    y_max: f64,
    log_min: f64,
    log_max: f64,
    logs: Vec<f64>,
}

impl Geom {
    fn x_of_f(&self, f: f64) -> f64 {
        PAD_LEFT + ((f.log10() - self.log_min) / (self.log_max - self.log_min)) * self.plot_w
    }
    fn x_of_i(&self, i: usize) -> f64 {
        let lg = self.logs.get(i).copied().unwrap_or(f64::NAN);
        PAD_LEFT + ((lg - self.log_min) / (self.log_max - self.log_min)) * self.plot_w
    }
    fn y_of_db(&self, db: f64) -> f64 {
        PAD_TOP + ((self.y_max - db) / (self.y_max - self.y_min)) * self.plot_h
    }
}

fn ctx_set(ctx: &CanvasRenderingContext2d, prop: &str, val: &JsValue) {
    let cj: JsValue = ctx.clone().into();
    dom::reflect_set(&cj, prop, val);
}

fn fill_style(ctx: &CanvasRenderingContext2d, color: &str) {
    ctx.set_fill_style(&JsValue::from_str(color));
}

fn stroke_style(ctx: &CanvasRenderingContext2d, color: &str) {
    ctx.set_stroke_style(&JsValue::from_str(color));
}

fn draw_polyline(
    ctx: &CanvasRenderingContext2d,
    geom: &Geom,
    arr: &[f64],
    color: &str,
    line_width: f64,
    dash: &[f64],
) {
    let n = arr.len().min(geom.logs.len());
    if n == 0 {
        return;
    }
    ctx.save();
    if !dash.is_empty() {
        let a = js_sys::Array::new();
        for d in dash {
            a.push(&JsValue::from_f64(*d));
        }
        ctx.set_line_dash(&a);
    }
    stroke_style(ctx, color);
    ctx.set_line_width(line_width);
    ctx_set(ctx, "lineJoin", &JsValue::from_str("round"));
    ctx.begin_path();
    for i in 0..n {
        let x = geom.x_of_i(i);
        let y = geom.y_of_db(arr[i]);
        if i == 0 {
            ctx.move_to(x, y);
        } else {
            ctx.line_to(x, y);
        }
    }
    ctx.stroke();
    ctx.restore();
}

/// The response shape of a filter type as a canvas path (peak if unknown).
fn node_shape(t: &str) -> Option<Path2d> {
    thread_local!(static PATHS: RefCell<[Option<Path2d>; 8]> = Default::default());
    let i = peq::NODE_SHAPES.iter().position(|shape| shape.0 == t).unwrap_or(0);
    PATHS.with(|paths| {
        let mut paths = paths.borrow_mut();
        if paths[i].is_none() {
            paths[i] = Path2d::new_with_path_string(peq::NODE_SHAPES[i].2).ok();
        }
        paths[i].clone()
    })
}

fn get_ctx(canvas: &HtmlCanvasElement) -> Option<CanvasRenderingContext2d> {
    let cj: JsValue = canvas.clone().into();
    let v = dom::call_method(&cj, "getContext", &[JsValue::from_str("2d")])?;
    v.dyn_into::<CanvasRenderingContext2d>().ok()
}

fn measure_size(wrapper: &Element) -> (f64, f64) {
    let rect = wrapper.get_bounding_client_rect();
    (
        rect.width().floor().max(300.0),
        rect.height().floor().max(150.0),
    )
}

fn arm_hidden_drop(window: &Window) {
    let armed = HIDDEN_ARMED.with(|a| {
        let mut a = a.borrow_mut();
        if *a {
            true
        } else {
            *a = true;
            false
        }
    });
    if armed {
        return;
    }
    let w = window.clone();
    dom::on_simple(
        &dom::document_js(&window.document().unwrap()),
        "visibilitychange",
        move || {
            let hidden = w
                .document()
                .map(|d| d.hidden())
                .unwrap_or(false);
            if hidden {
                BG_CACHE.with(|c| *c.borrow_mut() = None);
                CURVES_CACHE.with(|c| *c.borrow_mut() = None);
            } else {
                render(&w);
            }
        },
    );
}

fn observe_size(window: &Window, wrapper: &Element) {
    let wrapper_js = dom::js_value_of(wrapper);
    let already = OBSERVER.with(|o| {
        o.borrow()
            .as_ref()
            .map(|(_, el)| el == &wrapper_js)
            .unwrap_or(false)
    });
    if already {
        return;
    }
    let w = window.clone();
    let cb = Closure::wrap(Box::new(move |entries: JsValue| {
        let len = dom::reflect_get(&entries, "length").as_f64().unwrap_or(0.0) as usize;
        for i in 0..len.max(1) {
            let en = dom::reflect_get(&entries, &i.to_string());
            if en.is_null() || en.is_undefined() {
                continue;
            }
            let target = dom::reflect_get(&en, "target");
            let (cached_el, cw, ch) = SIZE_CACHE.with(|c| {
                let c = c.borrow();
                match &*c {
                    Some((el, cw, ch)) => (el.clone(), *cw, *ch),
                    None => (JsValue::NULL, 0.0, 0.0),
                }
            });
            if target != cached_el {
                continue;
            }
            let Some(doc) = w.document() else { continue };
            let Some(wrap) = dom::by_id(&doc, "canvasWrapper") else { continue };
            let (mut nw, mut nh) = measure_size(&wrap);
            // borderBoxSize preference (matches JS): entries[0].borderBoxSize[0]
            let bb = dom::reflect_get(&en, "borderBoxSize");
            let bb0 = dom::reflect_get(&bb, "0");
            if !bb0.is_null() && !bb0.is_undefined() {
                let iw = dom::reflect_get(&bb0, "inlineSize").as_f64();
                let ih = dom::reflect_get(&bb0, "blockSize").as_f64();
                if let (Some(iw), Some(ih)) = (iw, ih) {
                    nw = iw.floor().max(300.0);
                    nh = ih.floor().max(150.0);
                }
            }
            if nw == cw && nh == ch {
                continue;
            }
            SIZE_CACHE.with(|c| *c.borrow_mut() = Some((dom::js_value_of(&wrap), nw, nh)));
            let pending = OBSERVER_RAF.with(|r| {
                let mut r = r.borrow_mut();
                if *r {
                    true
                } else {
                    *r = true;
                    false
                }
            });
            if !pending {
                let w3 = w.clone();
                let raf_cb = Closure::wrap(Box::new(move || {
                    OBSERVER_RAF.with(|r| *r.borrow_mut() = false);
                    render(&w3);
                }) as Box<dyn FnMut()>);
                let f: JsValue = raf_cb.as_ref().unchecked_ref::<js_sys::Function>().clone().into();
                let _ = dom::call_method(&dom::window_js(&w), "requestAnimationFrame", &[f]);
                raf_cb.forget();
            }
        }
    }) as Box<dyn FnMut(JsValue)>);
    let Some(observer_ctor) = ({
        let v = dom::reflect_get(&dom::window_js(window), "ResizeObserver");
        if v.is_function() { Some(v) } else { None }
    }) else {
        return;
    };
    let observer_fn: js_sys::Function = observer_ctor.unchecked_into();
    let args = js_sys::Array::new();
    args.push(cb.as_ref().unchecked_ref::<js_sys::Function>());
    let Ok(observer) = js_sys::Reflect::construct(&observer_fn, &args) else {
        return;
    };
    let _ = dom::call_method(&observer, "observe", &[wrapper_js.clone()]);
    OBSERVER.with(|o| *o.borrow_mut() = Some((observer, wrapper_js)));
    arm_hidden_drop(window);
    cb.forget();
}

pub fn render(window: &Window) {
    let Some(doc) = window.document() else { return };
    let (Some(canvas_el), Some(wrapper)) = (
        dom::by_id(&doc, "frCanvas"),
        dom::by_id(&doc, "canvasWrapper"),
    ) else {
        return;
    };
    let computed_v = state_val(window, "computed");
    if computed_v.is_null() || computed_v.is_undefined() {
        return;
    }
    let Ok(canvas) = canvas_el.dyn_into::<HtmlCanvasElement>() else {
        return;
    };
    let dpr_raw = window.device_pixel_ratio();
    let dpr = dpr_raw.min(2.0);
    let wrapper_js = dom::js_value_of(&wrapper);
    let need_measure = SIZE_CACHE.with(|c| {
        let c = c.borrow();
        match &*c {
            Some((el, _, _)) => el != &wrapper_js,
            None => true,
        }
    }) || dom::reflect_get(&dom::window_js(window), "ResizeObserver").is_undefined();
    if need_measure {
        let (w, h) = measure_size(&wrapper);
        SIZE_CACHE.with(|c| *c.borrow_mut() = Some((wrapper_js.clone(), w, h)));
        observe_size(window, &wrapper);
    }
    let (width, height) = SIZE_CACHE.with(|c| {
        let c = c.borrow();
        match &*c {
            Some((_, w, h)) => (*w, *h),
            None => (0.0, 0.0),
        }
    });
    let dw = (width * dpr).floor() as u32;
    let dh = (height * dpr).floor() as u32;
    if canvas.width() != dw || canvas.height() != dh {
        canvas.set_width(dw.max(1));
        canvas.set_height(dh.max(1));
    }
    let Some(ctx) = get_ctx(&canvas) else { return };

    let is_light = doc
        .document_element()
        .and_then(|r| r.get_attribute("data-theme"))
        .map(|v| v == "light")
        .unwrap_or(false);
    let p = palette(is_light);
    ctx.save();
    ctx.scale(dpr, dpr);

    let f_min = state_num(window, "fMin", 20.0);
    let f_max = state_num(window, "fMax", 20000.0);
    let y_min = state_num(window, "yMin", -30.0);
    let y_max = state_num(window, "yMax", 30.0);
    let geom = Geom {
        width,
        height,
        plot_w: (width - PAD_LEFT - PAD_RIGHT).max(50.0),
        plot_h: (height - PAD_TOP - PAD_BOTTOM).max(50.0),
        f_min,
        f_max,
        y_min,
        y_max,
        log_min: f_min.log10(),
        log_max: f_max.log10(),
        logs: get_log_grid(window),
    };
    let n_grid = geom.logs.len();
    let grid_js = call_bridge(window, "getFreqGrid", &[]).unwrap_or(JsValue::NULL);
    let freqs = to_vec_f64(&grid_js);

    let bg_key = format!(
        "{}|{}|{}|{}|{}|{}|{}|{}",
        width as i64,
        height as i64,
        js_num_str(dpr),
        if is_light { 1 } else { 0 },
        js_num_str(f_min),
        js_num_str(f_max),
        js_num_str(y_min),
        js_num_str(y_max)
    );
    let no_bg_cache = js_truthy(&dom::reflect_get(&dom::window_js(window), "__noGraphCache"));
    let use_bg = !no_bg_cache
        && BG_CACHE.with(|c| {
            c.borrow()
                .as_ref()
                .map(|(k, _)| k == &bg_key)
                .unwrap_or(false)
        });
    if use_bg {
        let cached = BG_CACHE.with(|c| c.borrow().as_ref().map(|(_, el)| el.clone()));
        if let Some(bg) = cached {
            if let Ok(bg_canvas) = bg.dyn_into::<HtmlCanvasElement>() {
                ctx.draw_image_with_html_canvas_element_and_dw_and_dh(
                    &bg_canvas, 0.0, 0.0, width, height,
                );
            }
        }
    } else {
        match ctx.create_radial_gradient(
            width * 0.22,
            height * 0.14,
            10.0,
            width * 0.5,
            height * 0.5,
            width * 0.85,
        ) {
            Ok(grad) => {
                let _ = grad.add_color_stop(0.0, p.bg[0]);
                let _ = grad.add_color_stop(0.55, p.bg[1]);
                let _ = grad.add_color_stop(1.0, p.bg[2]);
                let gv: JsValue = grad.into();
                ctx.set_fill_style(&gv);
            }
            Err(_) => fill_style(&ctx, p.bg[1]),
        }
        ctx.fill_rect(0.0, 0.0, width, height);
    }

    let zones: [(&str, f64, f64, &str, &str); 4] = [
        ("BASS", 20.0, 200.0, p.zone_bg[0], p.zone_fg[0]),
        ("MIDRANGE", 200.0, 2000.0, p.zone_bg[1], p.zone_fg[1]),
        ("EAR GAIN", 2000.0, 4000.0, p.zone_bg[2], p.zone_fg[2]),
        ("TREBLE", 4000.0, 20000.0, p.zone_bg[3], p.zone_fg[3]),
    ];
    if !use_bg {
        ctx_set(&ctx, "letterSpacing", &JsValue::from_str("0px"));
        WM_TEXT_W.with(|c| *c.borrow_mut() = None);
        ctx.set_font("600 9px -apple-system, BlinkMacSystemFont, system-ui, sans-serif");
        ctx_set(&ctx, "textAlign", &JsValue::from_str("center"));
        ctx_set(&ctx, "textBaseline", &JsValue::from_str("middle"));
        for (label, f0, f1, bg, fg) in zones {
            let zf0 = f_min.max(f0);
            let zf1 = f_max.min(f1);
            if zf1 > zf0 {
                let zx0 = geom.x_of_f(zf0);
                let zx1 = geom.x_of_f(zf1);
                fill_style(&ctx, bg);
                ctx.fill_rect(zx0, 6.0, zx1 - zx0, 16.0);
                if zx1 - zx0 > 38.0 {
                    fill_style(&ctx, fg);
                    ctx.fill_text(label, 0.5 * (zx0 + zx1), 14.0);
                }
            }
        }
    }

    ctx.save();
    ctx.begin_path();
    ctx.rect(PAD_LEFT, PAD_TOP, geom.plot_w, geom.plot_h);
    ctx.clip();

    let grid_freqs: [f64; 28] = [
        20.0, 30.0, 40.0, 50.0, 60.0, 70.0, 80.0, 90.0, 100.0, 200.0, 300.0, 400.0, 500.0, 600.0,
        700.0, 800.0, 900.0, 1000.0, 2000.0, 3000.0, 4000.0, 5000.0, 6000.0, 7000.0, 8000.0, 9000.0,
        10000.0, 20000.0,
    ];
    let major_freqs: [f64; 10] = [20.0, 50.0, 100.0, 200.0, 500.0, 1000.0, 2000.0, 5000.0, 10000.0, 20000.0];
    if !use_bg {
        for gf in grid_freqs {
            if gf < f_min || gf > f_max {
                continue;
            }
            let x = geom.x_of_f(gf);
            stroke_style(&ctx, if major_freqs.contains(&gf) { p.grid_major } else { p.grid_minor });
            ctx.set_line_width(1.0);
            ctx.begin_path();
            ctx.move_to(x, PAD_TOP);
            ctx.line_to(x, PAD_TOP + geom.plot_h);
            ctx.stroke();
        }
    }

    let y_span = y_max - y_min;
    let db_step = if y_span <= 16.0 {
        1.0
    } else if y_span <= 32.0 {
        2.0
    } else if y_span <= 50.0 {
        3.0
    } else {
        6.0
    };
    let first_db = (y_min / db_step).ceil() * db_step;
    if !use_bg {
        let mut db = first_db;
        while db <= y_max {
            let y = geom.y_of_db(db);
            let is_zero = db.abs() < 1e-6;
            stroke_style(&ctx, if is_zero { p.zero_line } else { p.grid_minor });
            ctx.set_line_width(if is_zero { 1.25 } else { 1.0 });
            ctx.begin_path();
            ctx.move_to(PAD_LEFT, y);
            ctx.line_to(PAD_LEFT + geom.plot_w, y);
            ctx.stroke();
            db += db_step;
        }
    }

    ctx.restore();
    if !use_bg {
        ctx_set(&ctx, "letterSpacing", &JsValue::from_str("0px"));
        WM_TEXT_W.with(|c| *c.borrow_mut() = None);
        fill_style(&ctx, p.axis_text);
        ctx.set_font("11px -apple-system, BlinkMacSystemFont, system-ui, sans-serif");
        ctx_set(&ctx, "textAlign", &JsValue::from_str("right"));
        ctx_set(&ctx, "textBaseline", &JsValue::from_str("middle"));
        let mut db = first_db;
        while db <= y_max {
            let y = geom.y_of_db(db);
            let label = if db > 0.0 {
                format!("+{}", js_num_str(db))
            } else {
                js_num_str(db)
            };
            ctx.fill_text(&label, PAD_LEFT - 8.0, y);
            db += db_step;
        }
        ctx_set(&ctx, "textAlign", &JsValue::from_str("center"));
        ctx_set(&ctx, "textBaseline", &JsValue::from_str("top"));
        for gf in major_freqs {
            if gf < f_min || gf > f_max {
                continue;
            }
            let x = geom.x_of_f(gf);
            let label = if gf >= 1000.0 {
                format!("{}k", js_num_str(gf / 1000.0))
            } else {
                js_num_str(gf)
            };
            ctx.fill_text(&label, x, PAD_TOP + geom.plot_h + 8.0);
        }
    }

    if !use_bg && !no_bg_cache {
        let snapshot = doc
            .create_element("canvas")
            .ok()
            .and_then(|e| e.dyn_into::<HtmlCanvasElement>().ok());
        if let Some(bg_canvas) = snapshot {
            bg_canvas.set_width(canvas.width());
            bg_canvas.set_height(canvas.height());
            if let Some(bctx) = get_ctx(&bg_canvas) {
                bctx.draw_image_with_html_canvas_element(&canvas, 0.0, 0.0);
                BG_CACHE.with(|c| {
                    *c.borrow_mut() = Some((bg_key.clone(), bg_canvas.clone().into()));
                });
            }
        }
    }

    ctx.save();
    ctx.begin_path();
    ctx.rect(PAD_LEFT, PAD_TOP, geom.plot_w, geom.plot_h);
    ctx.clip();

    let comp = computed_v.clone();
    let vc = state_val(window, "visibleCurves");
    let vc_get = |k: &str| -> bool {
        if vc.is_null() || vc.is_undefined() {
            false
        } else {
            js_truthy(&obj_get(&vc, k))
        }
    };

    // 0. Live FFT fill + contour.
    let live_fft_on = vc_get("liveFft");
    let live_active = js_truthy(&state_val(window, "liveFftActive"));
    if live_fft_on && live_active {
        let fft_grid = to_vec_f64(&state_val(window, "liveFftGrid"));
        let y_of_fft = |dbfs: f64| -> f64 {
            let norm = ((dbfs + 120.0) / 126.0).clamp(0.0, 1.0);
            PAD_TOP + geom.plot_h - norm * geom.plot_h
        };
        ctx.save();
        ctx.begin_path();
        let base_bottom = PAD_TOP + geom.plot_h;
        let mut started = false;
        let mut first_x = PAD_LEFT;
        let mut last_x = PAD_LEFT + geom.plot_w;
        for i in 0..n_grid {
            let f = freqs.get(i).copied().unwrap_or(f64::NAN);
            if f < f_min * 0.95 || f > f_max * 1.05 {
                continue;
            }
            let x = geom.x_of_i(i);
            let y = y_of_fft(fft_grid.get(i).copied().unwrap_or(-120.0));
            if !started {
                first_x = x;
                ctx.move_to(x, base_bottom);
                ctx.line_to(x, y);
                started = true;
            } else {
                ctx.line_to(x, y);
            }
            last_x = x;
        }
        let _ = first_x;
        if started {
            ctx.line_to(last_x, base_bottom);
            ctx.close_path();
            let grad = ctx.create_linear_gradient(0.0, PAD_TOP, 0.0, base_bottom);
            let _ = grad.add_color_stop(0.0, p.live[0]);
            let _ = grad.add_color_stop(0.55, p.live[1]);
            let _ = grad.add_color_stop(1.0, p.live[2]);
            let gv: JsValue = grad.into();
            ctx.set_fill_style(&gv);
            ctx.fill();
            ctx.begin_path();
            let mut stroke_started = false;
            for i in 0..n_grid {
                let f = freqs.get(i).copied().unwrap_or(f64::NAN);
                if f < f_min * 0.95 || f > f_max * 1.05 {
                    continue;
                }
                let x = geom.x_of_i(i);
                let y = y_of_fft(fft_grid.get(i).copied().unwrap_or(-120.0));
                if !stroke_started {
                    ctx.move_to(x, y);
                    stroke_started = true;
                } else {
                    ctx.line_to(x, y);
                }
            }
            stroke_style(&ctx, p.live_stroke);
            ctx.set_line_width(1.1);
            ctx.stroke();
        }
        ctx.restore();
    }

    // Curves data (converted once per frame).
    let target_curve = to_vec_f64(&obj_get(&comp, "targetCurve"));
    let final_l = to_vec_f64(&obj_get(&comp, "finalL"));
    let final_r = to_vec_f64(&obj_get(&comp, "finalR"));
    let base_r = to_vec_f64(&obj_get(&comp, "baseR"));
    let pre_apo_r = to_vec_f64(&obj_get(&comp, "preApoR"));
    let net_l = to_vec_f64(&obj_get(&comp, "netDspL"));
    let net_r = to_vec_f64(&obj_get(&comp, "netDspR"));
    let brir_paths = obj_get(&comp, "brirPaths");
    let surr_df = obj_get(&comp, "surroundDf");
    let iem_loaded = js_truthy(&state_val(window, "iemLoaded"));
    // Curves without data are hidden in the legend (calculation-engine.js).
    let available = |key: &str| {
        call_window_fn(window, "isCurveAvailable", &[JsValue::from_str(key)])
            .map(|v| js_truthy(&v))
            .unwrap_or(true)
    };
    let pre_eq_shown = vc_get("preEqChain") && available("preEqChain");
    let net_eq_shown = vc_get("netEqCurve") && available("netEqCurve");

    let draw_curves = |c2: &CanvasRenderingContext2d| {
        // 1. Target + bounds.
        if vc_get("speakerTarget") && !target_curve.is_empty() {
            let bounds_db = call_bridge(window, "getTargetBoundsDb", &[])
                .and_then(|v| v.as_f64())
                .unwrap_or(2.5);
            if vc_get("targetBounds") {
                c2.save();
                c2.begin_path();
                for i in 0..n_grid.min(target_curve.len()) {
                    let x = geom.x_of_i(i);
                    let y = geom.y_of_db(target_curve[i] + bounds_db);
                    if i == 0 {
                        c2.move_to(x, y);
                    } else {
                        c2.line_to(x, y);
                    }
                }
                for i in (0..n_grid.min(target_curve.len())).rev() {
                    let x = geom.x_of_i(i);
                    let y = geom.y_of_db(target_curve[i] - bounds_db);
                    c2.line_to(x, y);
                }
                c2.close_path();
                fill_style(c2, p.bounds_fill);
                c2.fill();
                stroke_style(c2, p.bounds_stroke);
                c2.set_line_width(1.0);
                c2.stroke();
                c2.restore();
            }
            c2.save();
            let dash = js_sys::Array::new();
            dash.push(&JsValue::from(7u32));
            dash.push(&JsValue::from(4u32));
            c2.set_line_dash(&dash);
            stroke_style(c2, p.target);
            c2.set_line_width(2.0);
            c2.begin_path();
            for i in 0..n_grid.min(target_curve.len()) {
                let x = geom.x_of_i(i);
                let y = geom.y_of_db(target_curve[i]);
                if i == 0 {
                    c2.move_to(x, y);
                } else {
                    c2.line_to(x, y);
                }
            }
            c2.stroke();
            c2.restore();
        }
        // 3. BRIR paths.
        if vc_get("brirPaths") && !brir_paths.is_null() && !brir_paths.is_undefined() {
            draw_polyline(c2, &geom, &to_vec_f64(&obj_get(&brir_paths, "LL")), p.brir_ll, 1.2, &[]);
            draw_polyline(c2, &geom, &to_vec_f64(&obj_get(&brir_paths, "RR")), p.brir_rr, 1.2, &[3.0, 3.0]);
            draw_polyline(c2, &geom, &to_vec_f64(&obj_get(&brir_paths, "LR")), p.brir_lr, 1.0, &[]);
            draw_polyline(c2, &geom, &to_vec_f64(&obj_get(&brir_paths, "RL")), p.brir_rl, 1.0, &[2.0, 2.0]);
        }
        // 3b. Surround DF average.
        if !surr_df.is_null() && !surr_df.is_undefined() && vc_get("surroundDf") {
            draw_polyline(c2, &geom, &to_vec_f64(&obj_get(&surr_df, "avg")), p.surr_avg, 2.4, &[]);
        }
        // 4. Base IEM (right only, as JS).
        if vc_get("baseIem") && iem_loaded {
            draw_polyline(c2, &geom, &base_r, p.base, 1.5, &[3.0, 3.0]);
        }
        // 5. Pre-APO.
        if pre_eq_shown {
            draw_polyline(c2, &geom, &pre_apo_r, p.pre_apo, 1.6, &[6.0, 4.0]);
        }
        // 6. Net DSP.
        if net_eq_shown {
            draw_polyline(c2, &geom, &net_l, p.net_l, 1.6, &[]);
            draw_polyline(c2, &geom, &net_r, p.net_r, 1.6, &[4.0, 3.0]);
        }
        // 7. Final L/R glow + core.
        if vc_get("leftFinal") {
            draw_polyline(c2, &geom, &final_l, p.final_l_glow, 5.2, &[]);
            draw_polyline(c2, &geom, &final_l, p.final_l, 2.35, &[]);
        }
        if vc_get("rightFinal") {
            draw_polyline(c2, &geom, &final_r, p.final_r_glow, 5.2, &[]);
            draw_polyline(c2, &geom, &final_r, p.final_r, 2.35, &[]);
        }
    };

    let curves_key = format!(
        "{}|{}",
        bg_key,
        [
            vc_get("speakerTarget"),
            vc_get("targetBounds"),
            vc_get("brirPaths"),
            vc_get("surroundDf"),
            vc_get("baseIem"),
            pre_eq_shown,
            net_eq_shown,
            vc_get("leftFinal"),
            vc_get("rightFinal"),
            iem_loaded,
        ]
        .iter()
        .map(|b| if *b { "true" } else { "false" })
        .collect::<Vec<_>>()
        .join("|")
    );
    if !live_active {
        CURVES_CACHE.with(|c| *c.borrow_mut() = None);
    }
    let use_curves_cache = !no_bg_cache && live_fft_on && live_active;
    let cache_hit = use_curves_cache
        && CURVES_CACHE.with(|c| {
            c.borrow()
                .as_ref()
                .map(|(k, comp_ref, _)| k == &curves_key && comp_ref == &comp)
                .unwrap_or(false)
        });
    if cache_hit {
        let cached = CURVES_CACHE.with(|c| c.borrow().as_ref().map(|(_, _, el)| el.clone()));
        if let Some(el) = cached {
            if let Ok(cc) = el.dyn_into::<HtmlCanvasElement>() {
                ctx.draw_image_with_html_canvas_element_and_dw_and_dh(&cc, 0.0, 0.0, width, height);
            }
        }
    } else if !use_curves_cache {
        draw_curves(&ctx);
    } else {
        let made = doc
            .create_element("canvas")
            .ok()
            .and_then(|e| e.dyn_into::<HtmlCanvasElement>().ok())
            .and_then(|cc| {
                cc.set_width(canvas.width());
                cc.set_height(canvas.height());
                let cctx = get_ctx(&cc)?;
                cctx.save();
                cctx.scale(dpr, dpr);
                cctx.begin_path();
                cctx.rect(PAD_LEFT, PAD_TOP, geom.plot_w, geom.plot_h);
                cctx.clip();
                draw_curves(&cctx);
                cctx.restore();
                if !no_bg_cache {
                    CURVES_CACHE.with(|c| {
                        *c.borrow_mut() = Some((curves_key.clone(), comp.clone(), cc.clone().into()));
                    });
                }
                Some(cc)
            });
        if let Some(cc) = made {
            ctx.draw_image_with_html_canvas_element_and_dw_and_dh(&cc, 0.0, 0.0, width, height);
        }
    }

    // 8. Focus band preview + handles.
    let drag_state = call_bridge(window, "getEqDragState", &[]).unwrap_or(JsValue::NULL);
    let hovered = call_bridge(window, "getHoveredEqHandle", &[]).unwrap_or(JsValue::NULL);
    let focus_eq: Option<(usize, usize)> = if !drag_state.is_null()
        && obj_get(&drag_state, "active").as_bool() == Some(true)
    {
        Some((
            obj_get(&drag_state, "stageIdx").as_f64().unwrap_or(0.0) as usize,
            obj_get(&drag_state, "bandIdx").as_f64().unwrap_or(0.0) as usize,
        ))
    } else if !hovered.is_null() && !hovered.is_undefined() {
        Some((
            obj_get(&hovered, "stageIdx").as_f64().unwrap_or(0.0) as usize,
            obj_get(&hovered, "bandIdx").as_f64().unwrap_or(0.0) as usize,
        ))
    } else {
        None
    };
    if let Some((fs_idx, fb_idx)) = focus_eq {
        if let Some(band_v) = call_window_fn(
            window,
            "evalSingleBandResponseGrid",
            &[JsValue::from(fs_idx as u32), JsValue::from(fb_idx as u32)],
        ) {
            let band_curve = to_vec_f64(&band_v);
            if !band_curve.is_empty() {
                ctx.save();
                let zero_y = geom.y_of_db(0.0);
                ctx.begin_path();
                ctx.move_to(geom.x_of_i(0), zero_y);
                for i in 0..n_grid.min(band_curve.len()) {
                    ctx.line_to(geom.x_of_i(i), geom.y_of_db(band_curve[i]));
                }
                ctx.line_to(geom.x_of_i(n_grid - 1), zero_y);
                ctx.close_path();
                fill_style(&ctx, p.band_fill);
                ctx.fill();
                stroke_style(&ctx, p.band_stroke);
                ctx.set_line_width(1.5);
                let dash = js_sys::Array::new();
                dash.push(&JsValue::from(4u32));
                dash.push(&JsValue::from(3u32));
                ctx.set_line_dash(&dash);
                ctx.begin_path();
                for i in 0..n_grid.min(band_curve.len()) {
                    let x = geom.x_of_i(i);
                    let y = geom.y_of_db(band_curve[i]);
                    if i == 0 {
                        ctx.move_to(x, y);
                    } else {
                        ctx.line_to(x, y);
                    }
                }
                ctx.stroke();
                ctx.restore();
            }
        }
    }

    // Main Corrections nodes: a stem from 0 dB to each node, badged with its
    // filter's response shape (upside down for a cut).
    let pad_obj = new_obj();
    obj_set(&pad_obj, "left", &JsValue::from_f64(PAD_LEFT));
    obj_set(&pad_obj, "top", &JsValue::from_f64(PAD_TOP));
    obj_set(&pad_obj, "right", &JsValue::from_f64(PAD_RIGHT));
    obj_set(&pad_obj, "bottom", &JsValue::from_f64(PAD_BOTTOM));
    // Pan mode hides the nodes: nothing to edit there.
    let handles = if state_val(window, "graphToolMode").as_string().as_deref() == Some("pan") {
        None
    } else {
        call_window_fn(
            window,
            "getMainCorrectionsActiveHandles",
            &[pad_obj, JsValue::from_f64(geom.plot_w), JsValue::from_f64(geom.plot_h)],
        )
    };
    if let Some(handles_v) = handles {
        let handles = js_sys::Array::from(&handles_v);
        for i in 0..handles.length() {
            let h = handles.get(i);
            let hx = obj_get(&h, "x").as_f64().unwrap_or(0.0);
            let hy = obj_get(&h, "y").as_f64().unwrap_or(0.0);
            let hs = obj_get(&h, "stageIdx").as_f64().unwrap_or(-1.0) as i64;
            let hb = obj_get(&h, "bandIdx").as_f64().unwrap_or(-1.0) as i64;
            let focused = focus_eq.map(|(s, b)| s as i64 == hs && b as i64 == hb).unwrap_or(false);
            let t0 = obj_get(&h, "t0").as_string().unwrap_or_default();
            let g0 = obj_get(&h, "g0").as_f64().unwrap_or(0.0);
            let q = obj_get(&h, "q0").as_f64().unwrap_or(1.0);
            let colour = node_colour(&t0, q, is_light);
            ctx.save();
            stroke_style(&ctx, &colour);
            ctx.set_global_alpha(0.6);
            ctx.set_line_width(1.0);
            ctx.begin_path();
            ctx.move_to(hx, geom.y_of_db(0.0));
            ctx.line_to(hx, hy);
            ctx.stroke();
            ctx.set_global_alpha(1.0);

            ctx.save();
            let size = if focused { 1.3 } else { 1.0 };
            let _ = ctx.translate(hx, hy);
            let _ = ctx.scale(size, size);
            ctx.begin_path();
            let _ = ctx.arc(0.0, 0.0, 10.0, 0.0, std::f64::consts::TAU);
            ctx.set_line_width(2.0);
            stroke_style(&ctx, p.badge_bg);
            ctx.stroke();
            fill_style(&ctx, &colour);
            ctx.fill();
            if let Some(shape) = node_shape(&t0) {
                let flip = if g0 < 0.0 && !peq::is_no_gain(&t0) { -1.0 } else { 1.0 };
                let _ = ctx.scale(0.72, 0.72 * flip);
                ctx_set(&ctx, "lineCap", &JsValue::from_str("round"));
                ctx.set_line_width(2.6);
                ctx.stroke_with_path(&shape);
            }
            ctx.restore();

            if focused {
                let f0 = obj_get(&h, "f0").as_f64().unwrap_or(0.0);
                let f_txt = if f0 >= 1000.0 {
                    format!("{:.2}k", f0 / 1000.0)
                } else if f0 < 100.0 {
                    format!("{f0:.1}")
                } else {
                    format!("{f0:.0}")
                };
                let q0 = obj_get(&h, "q0").as_f64().unwrap_or(1.0);
                let name = peq::NODE_SHAPES
                    .iter()
                    .find(|shape| shape.0 == t0)
                    .map(|shape| shape.1.to_string())
                    .unwrap_or_else(|| t0.to_uppercase());
                let g_txt = if peq::is_no_gain(&t0) {
                    String::new()
                } else {
                    format!("  {}{} dB", if g0 >= 0.0 { "+" } else { "" }, js_to_fixed(g0, 1))
                };
                let badge_text = format!("{name}  {f_txt}Hz{g_txt}  Q {}", js_to_fixed(q0, 2));
                ctx_set(&ctx, "letterSpacing", &JsValue::from_str("0px"));
                ctx.set_font("600 10.5px -apple-system, BlinkMacSystemFont, system-ui, sans-serif");
                let tw = ctx
                    .measure_text(&badge_text)
                    .map(|m| m.width())
                    .unwrap_or_else(|_| badge_text.len() as f64 * 6.0)
                    + 14.0;
                let bx = (PAD_LEFT + 6.0).max((PAD_LEFT + geom.plot_w - tw - 6.0).min(hx - tw / 2.0));
                let by = if hy > PAD_TOP + 46.0 { hy - 42.0 } else { hy + 22.0 };
                fill_style(&ctx, p.badge_bg);
                stroke_style(&ctx, p.badge_stroke);
                ctx.set_line_width(1.0);
                ctx.begin_path();
                let ctx_js: JsValue = ctx.clone().into();
                let _ = dom::call_method(
                    &ctx_js,
                    "roundRect",
                    &[
                        JsValue::from_f64(bx),
                        JsValue::from_f64(by),
                        JsValue::from_f64(tw),
                        JsValue::from(20u32),
                        JsValue::from(6u32),
                    ],
                );
                ctx.fill();
                ctx.stroke();
                fill_style(&ctx, p.badge_text);
                ctx_set(&ctx, "textAlign", &JsValue::from_str("left"));
                ctx_set(&ctx, "textBaseline", &JsValue::from_str("middle"));
                let _ = ctx.fill_text(&badge_text, bx + 7.0, by + 10.0);
            }
            ctx.restore();
        }
    }

    // Hover crosshair + dots.
    let hover_idx = state_num(window, "hoverIdx", -1.0) as i64;
    if hover_idx >= 0 && (hover_idx as usize) < n_grid {
        let hx = geom.x_of_i(hover_idx as usize);
        stroke_style(&ctx, p.hover_line);
        ctx.set_line_width(1.0);
        ctx.begin_path();
        ctx.move_to(hx, PAD_TOP);
        ctx.line_to(hx, PAD_TOP + geom.plot_h);
        ctx.stroke();
        let dot = |val: f64, color: &str| {
            fill_style(&ctx, color);
            ctx.begin_path();
            ctx.arc(hx, geom.y_of_db(val), 4.0, 0.0, std::f64::consts::TAU);
            ctx.fill();
        };
        if vc_get("leftFinal") {
            if let Some(v) = final_l.get(hover_idx as usize) {
                dot(*v, p.dot_l);
            }
        }
        if vc_get("rightFinal") {
            if let Some(v) = final_r.get(hover_idx as usize) {
                dot(*v, p.dot_r);
            }
        }
    }

    ctx.restore();

    // Plot border.
    stroke_style(&ctx, p.border);
    ctx.set_line_width(1.0);
    ctx.stroke_rect(PAD_LEFT, PAD_TOP, geom.plot_w, geom.plot_h);

    // Watermark.
    let wm_size = (width * 0.016).clamp(10.0, 16.0);
    ctx.save();
    ctx.set_font(&format!("italic 700 {wm_size}px -apple-system, BlinkMacSystemFont, system-ui, sans-serif"));
    ctx_set(&ctx, "letterSpacing", &JsValue::from_str("0.5px"));
    let wm_w = WM_TEXT_W.with(|c| {
        let mut c = c.borrow_mut();
        match &*c {
            Some((size, w)) if *size == wm_size => *w,
            _ => {
                let w = ctx
                    .measure_text("dsp.kamikami.eu")
                    .map(|m| m.width())
                    .unwrap_or(90.0);
                *c = Some((wm_size, w));
                w
            }
        }
    });
    if geom.plot_w >= 220.0 && wm_w <= geom.plot_w * 0.45 {
        let mut wm_y = PAD_TOP + 14.0;
        let hint_shown = doc
            .get_element_by_id("emptyCanvasHint")
            .map(|e| {
                let ej = dom::js_value_of(&e);
                let cl = dom::reflect_get(&ej, "classList");
                dom::call_method(&cl, "contains", &[JsValue::from_str("hidden")])
                    .and_then(|v| v.as_bool())
                    .map(|hidden| !hidden)
                    .unwrap_or(false)
            })
            .unwrap_or(false);
        if hint_shown {
            wm_y = WM_Y.with(|c| {
                let mut c = c.borrow_mut();
                match &*c {
                    Some((w, true, y)) if *w == width => *y,
                    _ => {
                        let y = doc.get_element_by_id("emptyCanvasHint").map(|e| {
                            let html: HtmlElement = e.dyn_into().unwrap_or_else(|_| {
                                // Non-HTML fallback: 0 offsets.
                                doc.create_element("div")
                                    .ok()
                                    .and_then(|d| d.dyn_into::<HtmlElement>().ok())
                                    .unwrap_or_else(|| web_sys::window().unwrap().document().unwrap().create_element("div").unwrap().dyn_into::<HtmlElement>().unwrap())
                            });
                            (PAD_TOP + 14.0).max(html.offset_top() as f64 + html.offset_height() as f64 + 10.0)
                        }).unwrap_or(PAD_TOP + 14.0);
                        *c = Some((width, true, y));
                        y
                    }
                }
            });
        } else {
            WM_Y.with(|c| *c.borrow_mut() = Some((width, false, wm_y)));
        }
        ctx_set(&ctx, "globalAlpha", &JsValue::from_f64(0.5));
        fill_style(&ctx, p.zone_fg[3]);
        ctx_set(&ctx, "textAlign", &JsValue::from_str("right"));
        ctx_set(&ctx, "textBaseline", &JsValue::from_str("middle"));
        ctx.fill_text("dsp.kamikami.eu", PAD_LEFT + geom.plot_w - 14.0, wm_y);
    }
    ctx_set(&ctx, "letterSpacing", &JsValue::from_str("0px"));
    ctx.restore();
    ctx.restore();
}

fn js_num_str(v: f64) -> String {
    if v.fract() == 0.0 && v.abs() < 9.0e15 {
        format!("{}", v as i64)
    } else {
        format!("{v}")
    }
}

fn js_to_fixed(x: f64, digits: usize) -> String {
    if !x.is_finite() {
        return format!("{x}");
    }
    let scale = 10f64.powi(digits as i32);
    let rounded = (x * scale + 0.5).floor() / scale;
    format!("{rounded:.digits$}", digits = digits)
}


fn call_window_fn(window: &Window, name: &str, args: &[JsValue]) -> Option<JsValue> {
    let wj = dom::window_js(window);
    let f = dom::reflect_get(&wj, name);
    if !f.is_function() {
        return None;
    }
    let func: js_sys::Function = f.unchecked_into();
    match args.len() {
        0 => func.call0(&JsValue::UNDEFINED).ok(),
        1 => func.call1(&JsValue::UNDEFINED, &args[0]).ok(),
        2 => func.call2(&JsValue::UNDEFINED, &args[0], &args[1]).ok(),
        3 => func.call3(&JsValue::UNDEFINED, &args[0], &args[1], &args[2]).ok(),
        _ => None,
    }
}

fn new_obj() -> JsValue {
    js_sys::Object::new().into()
}

fn obj_get(o: &JsValue, key: &str) -> JsValue {
    dom::reflect_get(o, key)
}

fn obj_set(o: &JsValue, key: &str, val: &JsValue) {
    dom::reflect_set(o, key, val);
}

pub fn init(window: &Window) -> bool {
    let b = bridge(window);
    if b.is_null() || b.is_undefined() {
        return false;
    }
    let w = window.clone();
    let cb = Closure::wrap(Box::new(move || {
        render(&w);
    }) as Box<dyn FnMut()>);
    let v: JsValue = cb.as_ref().unchecked_ref::<js_sys::Function>().clone().into();
    dom::reflect_set(&dom::window_js(window), "renderCanvas", &v);
    cb.forget();
    // Flush boot-stub queue.
    let wj = dom::window_js(window);
    if dom::reflect_get(&wj, "__graphDirty").as_bool() == Some(true) {
        dom::reflect_set(&wj, "__graphDirty", &JsValue::from_bool(false));
        render(window);
    }
    true
}

#[cfg(test)]
mod node_colour_tests {
    use super::node_colour;

    #[test]
    fn hue_by_type_shade_by_q() {
        assert_eq!(node_colour("pk", 0.1, false), "hsl(270, 80%, 52%)");
        assert_eq!(node_colour("pk", 25.0, false), "hsl(270, 80%, 84%)");
        assert_eq!(node_colour("hs", 0.3, true), "hsl(28, 90%, 46%)");
        assert_eq!(node_colour("hs", 10.0, true), "hsl(28, 90%, 24%)");
    }
}
