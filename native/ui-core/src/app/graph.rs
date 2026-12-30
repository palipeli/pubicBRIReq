//! Pointer and wheel on the graph (EQ nodes, panning, readout) and the controls
//! around it. Drawing is graph_render.rs.

use std::cell::{Cell, RefCell};

use app_core::graph as geometry;

use super::{brir, calc, controls::segmented_thumb, files, pipeline, state::{grid, shared, target, GRID_SIZE}};
use crate::{args, js::*, obj, peq_handlers as peq};

#[derive(Clone, Copy)]
struct Pointer {
    x: f64,
    y: f64,
    shift: bool,
}

#[derive(Clone, Copy)]
struct Pan {
    x: f64,
    y: f64,
    view: [f64; 4], // fMin, fMax, yMin, yMax
}

struct ReadoutDom {
    fl: J,
    fr: J,
    net: J,
    target_label: J,
    target_val: J,
    bounds_row: J,
    bounds_label: J,
    bounds_val: J,
}

thread_local! {
    static PAN: Cell<Option<Pan>> = const { Cell::new(None) };
    static MOVED: Cell<Option<Pointer>> = const { Cell::new(None) };
    static HELP: RefCell<String> = const { RefCell::new(String::new()) };
    static READOUT: RefCell<Option<ReadoutDom>> = const { RefCell::new(None) };
    static LAST_CURSOR: Cell<&'static str> = const { Cell::new("") };
    static TOOLTIP_SHOWN: Cell<bool> = const { Cell::new(false) };
    static LAST_HOVER: Cell<(i32, i32, i32)> = const { Cell::new((-2, -1, -1)) };
}

pub fn render() {
    win().call("renderCanvas", &[]);
}

fn drag() -> J {
    win().get("eqDragState")
}

fn hovered() -> Option<J> {
    win().get("hoveredEqHandle").opt()
}

fn hover(handle: Option<J>) {
    win().set("hoveredEqHandle", handle.unwrap_or(NULL));
}

fn view() -> [f64; 4] {
    let s = state();
    ["fMin", "fMax", "yMin", "yMax"].map(|k| s.f64(k))
}

fn set_view(v: [f64; 4]) {
    let s = state();
    for (key, v) in ["fMin", "fMax", "yMin", "yMax"].iter().zip(v) {
        s.set(key, v);
    }
}

/// The canvas in CSS pixels, and where the plot is in it.
#[derive(Clone, Copy)]
struct Plot {
    left: f64,
    top: f64,
    width: f64,
    height: f64,
}

impl Plot {
    fn now() -> Plot {
        let r = id("frCanvas").call("getBoundingClientRect", &[]);
        Plot { left: r.f64("left"), top: r.f64("top"), width: r.f64("width"), height: r.f64("height") }
    }
    fn w(&self) -> f64 {
        geometry::plot_w(self.width)
    }
    fn h(&self) -> f64 {
        geometry::plot_h(self.height)
    }
    fn contains(&self, x: f64, y: f64) -> bool {
        (geometry::PAD_LEFT..=geometry::PAD_LEFT + self.w()).contains(&x) && (geometry::PAD_TOP..=geometry::PAD_TOP + self.h()).contains(&y)
    }
    fn freq(&self, x: f64) -> f64 {
        let [lo, hi, ..] = view();
        geometry::x_to_freq(x, lo, hi, self.width)
    }
    fn db(&self, y: f64) -> f64 {
        let [.., lo, hi] = view();
        geometry::y_to_db(y, lo, hi, self.height)
    }
    /// The EQ node at the point.
    fn hit(&self, x: f64, y: f64) -> Option<J> {
        if state().str("graphToolMode") != "eq" {
            return None;
        }
        let pad = obj! { "left" => geometry::PAD_LEFT, "top" => geometry::PAD_TOP, "right" => geometry::PAD_RIGHT, "bottom" => geometry::PAD_BOTTOM };
        let handles = J(peq::active_handles(&web_sys::window()?, &pad.0, self.w(), self.h()));
        let at: Vec<[f64; 2]> = handles.iter().map(|h| [h.f64("x"), h.f64("y")]).collect();
        usize::try_from(geometry::nearest_handle(x, y, &at)).ok().map(|i| handles.idx(i))
    }
}

fn band_params(h: &J) -> Option<(J, usize, usize)> {
    let (stage, band) = (h.f64("stageIdx"), h.f64("bandIdx"));
    if stage < 0.0 || band < 0.0 {
        return None;
    }
    let p = pipeline::stage_at(stage as usize)?.get("parameters").opt()?;
    Some((p, stage as usize, band as usize))
}

fn sync_row(stage: usize, band: usize) {
    if let Some(w) = web_sys::window() {
        peq::sync_row(&w, stage, band);
    }
}

fn delete(handle: &J) {
    let Some((p, stage, band)) = band_params(handle) else { return };
    p.set(&format!("e{band}"), false);
    p.set(&format!("g{band}"), 0);
    hover(None);
    close_menu();
    sync_row(stage, band);
    calc::recalculate(false);
}

/// Shelf with a neutral slope; the corner stays where the node is.
fn make_shelf(p: &J, band: usize, kind: &J) {
    let key = format!("t{band}");
    if p.get(&key) != *kind {
        p.set(&key, kind);
        p.set(&format!("q{band}"), 0.71);
    }
}

fn close_menu() {
    id("eqDotTypeMenu").class("hidden", true);
}

fn open_menu(hit: J, x: f64, y: f64, plot: Plot) {
    let Some((p, ..)) = band_params(&hit) else { return };
    let (menu, list) = (id("eqDotTypeMenu"), id("eqDotTypeMenuList"));
    let f = hit.f64("f0");
    text_of("eqDotTypeMenuHeader", &if f >= 1000.0 { format!("{} kHz", fix(f / 1000.0, 2)) } else { format!("{f} Hz") });
    let now = p.get(&format!("t{}", hit.f64("bandIdx"))).or("pk".into()).text().to_lowercase();
    let mut html: String = crate::peq::NODE_SHAPES.iter().map(|(kind, name, path)| {
        let (look, mark) = if *kind == now {
            ("bg-purple-500/30 text-white border border-purple-300/40", r#"<span class="text-purple-200 text-[10px]">✓</span>"#)
        } else {
            ("text-slate-200 hover:bg-white/10 border border-transparent", "")
        };
        format!(r#"<button type="button" data-filter-type="{kind}" class="w-full flex items-center justify-between gap-2 px-2.5 py-1.5 rounded-xl text-left transition {look}"><span class="flex items-center gap-3"><svg width="20" height="14" viewBox="-11 -8 22 16" fill="none" stroke="currentColor" stroke-width="1.75" stroke-linecap="round" aria-hidden="true"><path d="{path}"/></svg>{name}</span>{mark}</button>"#)
    }).collect();
    html += r#"<button type="button" data-filter-delete class="w-full px-2.5 py-1.5 rounded-xl text-left text-rose-300 hover:bg-white/10 border border-transparent">Delete</button>"#;
    list.set("innerHTML", html);
    list.set("onclick", function(move |[e, ..]| {
        e.call("stopPropagation", &[]);
        let button = e.get("target").call("closest", args!["button"]);
        let kind = button.at("dataset.filterType");
        if button.at("dataset.filterDelete").some() {
            delete(&hit);
        } else if let (true, Some((p, stage, band))) = (kind.truthy(), band_params(&hit)) {
            p.set(&format!("t{band}"), &kind);
            if let Some(h) = hovered().filter(|h| h.get("stageIdx") == hit.get("stageIdx") && h.get("bandIdx") == hit.get("bandIdx")) {
                h.set("t0", &kind);
            }
            sync_row(stage, band);
            calc::recalculate(false);
            close_menu();
        }
        DONE
    }));
    menu.class("hidden", false);
    let place = |at: f64, room: f64, size: f64| format!("{}px", (at + 8.0).min(room - size - 8.0).max(8.0));
    let style = menu.get("style");
    style.set("left", place(x, plot.width, menu.get("offsetWidth").or(180.into()).num()));
    style.set("top", place(y, plot.height, menu.get("offsetHeight").or(260.into()).num()));
}

fn pointer_down(e: J) {
    let plot = Plot::now();
    let (x, y) = (e.f64("clientX") - plot.left, e.f64("clientY") - plot.top);
    let (inside, button) = (plot.contains(x, y), e.f64("button"));
    let capture = || id("frCanvas").call("setPointerCapture", args![e.get("pointerId")]);
    close_menu();
    let hit = if inside { plot.hit(x, y) } else { None };
    if button == 2.0 {
        if let Some(hit) = hit {
            return open_menu(hit, x, y, plot);
        }
    }
    if state().str("graphToolMode") != "eq" || button != 0.0 || e.bool("altKey") || !inside {
        PAN.set(Some(Pan { x: e.f64("clientX"), y: e.f64("clientY"), view: view() }));
        capture();
        return;
    }
    let (freq, db) = (plot.freq(x), plot.db(y));
    let is_new = hit.is_none();
    let (at, start_db, start_gain, snapshot) = match hit {
        Some(hit) => (hit.clone(), db, hit.f64("g0"), NULL),
        // A new node takes the gain under the cursor.
        None => {
            let Some(w) = web_sys::window() else { return };
            let made = J(peq::allocate_band(&w, freq));
            (made.clone(), 0.0, 0.0, made.get("snapshot"))
        }
    };
    let corner = at.f64_or("f0", freq);
    let d = drag();
    for (key, value) in [
        ("active", true.into()), ("isNew", is_new.into()), ("stageIdx", at.get("stageIdx")), ("bandIdx", at.get("bandIdx")),
        ("startX", x.into()), ("startY", y.into()), ("startDb", start_db.into()), ("startGain", start_gain.into()),
        ("moved", false.into()), ("qChanged", false.into()), ("snapshot", snapshot),
        ("shelfType", if corner < 632.0 { "ls" } else { "hs" }.into()),
    ] {
        d.set(key, value);
    }
    if e.bool("shiftKey") {
        if let Some((p, stage, band)) = band_params(&d) {
            make_shelf(&p, band, &d.get("shelfType"));
            sync_row(stage, band);
        }
    }
    capture();
    calc::recalculate(false);
}

fn move_node(d: &J, plot: Plot, x: f64, y: f64, shift: bool) {
    if (x - d.f64("startX")).hypot(y - d.f64("startY")) > 3.0 {
        d.set("moved", true);
    }
    // A click or double-click must not nudge the node.
    if !d.bool("moved") {
        return;
    }
    let Some((p, stage, band)) = band_params(d) else { return };
    let f = plot.freq(x.clamp(geometry::PAD_LEFT, geometry::PAD_LEFT + plot.w())).clamp(20.0, 20000.0);
    let db = plot.db(y.clamp(geometry::PAD_TOP - 0.25 * plot.h(), geometry::PAD_TOP + 1.25 * plot.h()));
    p.set(&format!("f{band}"), if f < 100.0 { round(f * 2.0) / 2.0 } else { round(f) });
    p.set(&format!("g{band}"), (round((d.f64("startGain") + db - d.f64("startDb")) * 10.0) / 10.0).clamp(-30.0, 30.0));
    p.set(&format!("e{band}"), true);
    if shift {
        make_shelf(&p, band, &d.get("shelfType"));
    }
    sync_row(stage, band);
    calc::recalculate(false);
}

fn init_readout_dom() -> ReadoutDom {
    let rows = id("ttRows");
    rows.set("textContent", "");
    let make_row = |look: &str, name: &str, value_look: &str| {
        let div = create("div");
        div.set("className", "flex justify-between gap-4");
        let label = create("span");
        label.set("className", look);
        label.set("textContent", name);
        let value = create("span");
        if !value_look.is_empty() {
            value.set("className", value_look);
        }
        div.call("appendChild", args![&label]);
        div.call("appendChild", args![&value]);
        rows.call("appendChild", args![&div]);
        (div, label, value)
    };
    let strong = "text-white font-semibold";
    let (_, _, fl) = make_row("text-cyan-400", "Final Left:", strong);
    let (_, _, fr) = make_row("text-orange-400", "Final Right:", strong);
    let (_, _, net) = make_row("text-purple-300", "Net DSP+BRIR:", "");
    let (_, target_label, target_val) = make_row("text-emerald-300", "", "");
    let (bounds_row, bounds_label, bounds_val) = make_row("text-emerald-200/70", "", "");
    ReadoutDom { fl, fr, net, target_label, target_val, bounds_row, bounds_label, bounds_val }
}

fn show_readout(i: usize) {
    let c = state().get("computed");
    let f = grid()[i];
    text_of("ttFreq", &if f >= 1000.0 { format!("{} kHz", fix(f / 1000.0, 2)) } else { format!("{} Hz", fix(f, 1)) });
    let at = |key: &str| c.get(key).idx(i).num();
    let db = |v: f64| format!("{} dB", signed(v, 2));
    let (goal, bounds) = (at("targetCurve"), shared().targets.bounds_db);
    let show_bounds = state().at("visibleCurves.targetBounds").0 != false;
    READOUT.with_borrow_mut(|slot| {
        let dom = slot.get_or_insert_with(init_readout_dom);
        dom.fl.set_text(&db(at("finalL")));
        dom.fr.set_text(&db(at("finalR")));
        dom.net.set_text(&format!("{} / {}", db(at("netDspL")), db(at("netDspR"))));
        dom.target_label.set_text(&format!("{}:", target().label));
        dom.target_val.set_text(&db(goal));
        dom.bounds_row.class("hidden", !show_bounds);
        if show_bounds {
            dom.bounds_label.set_text(&format!("Target Bounds (\u{00b1}{bounds} dB):"));
            dom.bounds_val.set_text(&format!("{} / {}", db(goal - bounds), db(goal + bounds)));
        }
    });
}

fn apply_move() {
    let Some(at) = MOVED.take() else { return };
    let plot = Plot::now();
    let (x, y) = (at.x - plot.left, at.y - plot.top);
    let d = drag();
    if d.bool("active") {
        return move_node(&d, plot, x, y, at.shift);
    }
    if let Some(pan) = PAN.get() {
        let [f0, f1, y0, y1] = pan.view;
        let (f0, f1, y0, y1) = geometry::pan_view(f0, f1, y0, y1, at.x - pan.x, at.y - pan.y, plot.w(), plot.h());
        set_view([f0, f1, y0, y1]);
        return render();
    }
    let s = state();
    let readout = plot.contains(x, y) && s.bool("computed");
    let (hover_idx, stage_idx, band_idx) = if readout {
        let node = plot.hit(x, y);
        let cursor = if node.is_some() { "move" } else { tool_cursor() };
        if LAST_CURSOR.replace(cursor) != cursor {
            id("frCanvas").get("style").set("cursor", cursor);
        }
        let (st, bd) = node.as_ref().map_or((-1, -1), |h| (h.f64_or("stageIdx", -1.0) as i32, h.f64_or("bandIdx", -1.0) as i32));
        let last = (GRID_SIZE - 1) as f64;
        let i = round((plot.freq(x) / 20.0).ln() / 1000f64.ln() * last).clamp(0.0, last) as i32;
        hover(node);
        (i, st, bd)
    } else {
        hover(None);
        (-1, -1, -1)
    };
    if TOOLTIP_SHOWN.replace(readout) != readout {
        id("hoverTooltip").class("hidden", !readout);
    }
    let key = (hover_idx, stage_idx, band_idx);
    if LAST_HOVER.replace(key) == key {
        return;
    }
    s.set("hoverIdx", hover_idx);
    if readout {
        show_readout(hover_idx as usize);
    }
    render();
}

fn end_drag() {
    PAN.set(None);
    let d = drag();
    if !d.bool("active") {
        return;
    }
    d.set("active", false);
    let snapshot = d.get("snapshot");
    d.set("snapshot", NULL);
    let gain = band_params(&d).map_or(0.0, |(p, _, band)| p.f64_or(&format!("g{band}"), 0.0));
    let untouched = d.bool("isNew") && !d.bool("moved") && !d.bool("qChanged") && gain.abs() < 0.05;
    match web_sys::window() {
        Some(w) if untouched => peq::rollback_allocation(&w, d.f64("stageIdx") as usize, d.f64("bandIdx") as usize, &snapshot.0),
        _ => render(),
    }
}

/// The wheel sets the Q of the node held or pointed at; it never zooms.
fn wheel(e: J) {
    let d = drag();
    let active = d.bool("active");
    let Some(node) = (if active { Some(d.clone()) } else { hovered() }) else { return };
    e.call("preventDefault", &[]);
    let Some((p, stage, band)) = band_params(&node) else { return };
    let key = format!("q{band}");
    let q = p.get(&key).or(1.41.into()).num() * if e.f64("deltaY") < 0.0 { 1.15 } else { 1.0 / 1.15 };
    p.set(&key, (round(q * 1000.0) / 1000.0).clamp(0.1, 25.0));
    if active {
        d.set("qChanged", true);
    }
    sync_row(stage, band);
    calc::recalculate(false);
}

fn tool_cursor() -> &'static str {
    if state().str("graphToolMode") == "eq" { "crosshair" } else { "grab" }
}

pub fn set_tool(mode: &str) {
    state().set("graphToolMode", mode);
    let eq = mode == "eq";
    for (button, on, tint) in [("toolModeEqBtn", eq, "purple"), ("toolModePanBtn", !eq, "sky")] {
        let look = if on { "font-semibold text-white" } else { "font-medium text-slate-300 hover:text-white" };
        id(button).set("className", format!("lg-seg-btn px-2.5 py-1 text-xs {look}"));
        if on {
            segmented_thumb("toolModeSeg", &id(button), tint);
        }
    }
    let cursor = tool_cursor();
    LAST_CURSOR.set(cursor);
    id("frCanvas").get("style").set("cursor", cursor);
    let help = if eq { HELP.with_borrow(String::clone) } else { "<span>Drag: Pan</span><span>•</span><span>Dbl-Click: Reset</span>".into() };
    id("canvasHelpPill").set("innerHTML", help);
    close_menu();
    hover(None);
    render();
}

pub fn set_anchor(mode: &str) {
    state().set("anchorMode", mode);
    for (button, name) in [("btnNormLinked", "linked"), ("btnNormIndep", "independent"), ("btnRawSpl", "raw")] {
        let look = if name == mode { "text-white" } else { "text-slate-300 hover:text-white" };
        id(button).set("className", format!("lg-seg-btn px-2 py-1.5 text-[11px] font-semibold {look}"));
        if name == mode {
            segmented_thumb("anchorModeSeg", &id(button), "emerald");
        }
    }
    calc::recalculate(false);
}

pub fn show_trim() {
    let trim = state().f64_or("offsetTrimDb", 0.0);
    id("offsetTrimSlider").set("value", num_text(trim));
    text_of("offsetTrimVal", &format!("{} dB", signed(trim, 1)));
}

fn set_trim(db: f64) {
    state().set("offsetTrimDb", db);
    show_trim();
    calc::recalculate(false);
}

fn show_scale(chosen: &str) {
    for button in doc().all(".yscale-btn") {
        let look = if button.at("dataset.yscale").text() == chosen { "lg-btn-sky" } else { "text-slate-200" };
        button.set("className", format!("yscale-btn lg-btn px-2.5 py-1 text-xs font-mono {look}"));
    }
}

fn zoom(inward: bool) {
    let [f0, f1, lo, hi] = view();
    let (lo, hi) = if inward { geometry::zoom_in_y(lo, hi) } else { geometry::zoom_out_y(lo, hi) };
    set_view([f0, f1, lo, hi]);
    render();
}

fn reset_view() {
    set_view([20.0, 20000.0, -30.0, 30.0]);
    show_scale("-30,30");
    render();
}

/// A select or checkbox that changes one value of the state.
fn setting(control: &str, key: &'static str, from: &'static str, brir_changed: bool) {
    id(control).on("change", move |e| {
        state().set(key, e.get("target").get(from));
        if key != "smoothDomain" && key != "brirSumMode" {
            engine().set("brirBufferCacheKey", "");
        }
        if brir_changed {
            brir::analyze();
        }
        calc::recalculate(false);
    });
}

pub fn init() {
    HELP.set(id("canvasHelpPill").str("innerHTML"));
    for pill in doc().all(".smooth-pill") {
        pill.clone().on("click", move |_| files::set_smoothing(parse_float(&pill.at("dataset.oct").text())));
    }
    id("smoothSlider").on("input", |_| files::set_smoothing(parse_float(&value_of("smoothSlider"))));
    for (button, mode) in [("btnNormLinked", "linked"), ("btnNormIndep", "independent"), ("btnRawSpl", "raw")] {
        id(button).on("click", move |_| set_anchor(mode));
    }
    id("offsetTrimSlider").on("input", |_| set_trim(parse_float(&value_of("offsetTrimSlider"))));
    id("resetTrimBtn").on("click", |_| set_trim(0.0));
    setting("brirSumMode", "brirSumMode", "value", false);
    setting("channelMapSelect", "channelOrder", "value", true);
    setting("brirTimeWindow", "brirTimeWindow", "value", true);
    setting("smoothDomainMode", "smoothDomain", "value", false);
    setting("brirNorm1kToggle", "brirNorm1k", "checked", false);

    for button in doc().all(".yscale-btn") {
        button.clone().on("click", move |_| {
            let scale = button.at("dataset.yscale").text();
            if let Some((lo, hi)) = scale.split_once(',') {
                let [f0, f1, ..] = view();
                set_view([f0, f1, parse_float(lo), parse_float(hi)]);
            }
            show_scale(&scale);
            render();
        });
    }
    id("zoomInBtn").on("click", |_| zoom(true));
    id("zoomOutBtn").on("click", |_| zoom(false));
    id("resetViewBtn").on("click", |_| reset_view());
    id("toolModeEqBtn").on("click", |_| set_tool("eq"));
    id("toolModePanBtn").on("click", |_| set_tool("pan"));
    for button in doc().all(".legend-toggle") {
        button.clone().on("click", move |_| {
            let key = button.at("dataset.curve").text();
            let visible = state().get("visibleCurves");
            let on = !visible.bool(&key);
            visible.set(&key, on);
            button.class("opacity-45", !on);
            // These are only calculated while shown.
            if key == "preEqChain" || key == "brirPaths" { calc::recalculate(false) } else { render() }
        });
    }

    let canvas = id("frCanvas");
    canvas.on("contextmenu", |e| {
        e.call("preventDefault", &[]);
    });
    canvas.on("wheel", wheel);
    canvas.on("pointerdown", pointer_down);
    let frame = function(|_| {
        apply_move();
        DONE
    });
    canvas.on_passive("pointermove", move |e| {
        let first = MOVED.replace(Some(Pointer { x: e.f64("clientX"), y: e.f64("clientY"), shift: e.bool("shiftKey") })).is_none();
        if first {
            win().call("requestAnimationFrame", args![&frame]);
        }
    });
    canvas.on("pointerup", |_| {
        // A move still waiting for its frame, or a quick drag loses its end.
        apply_move();
        end_drag();
    });
    canvas.on("pointercancel", |_| end_drag());
    canvas.on("pointerleave", |_| {
        if !drag().bool("active") {
            PAN.set(None);
            hover(None);
            state().set("hoverIdx", -1);
            id("hoverTooltip").class("hidden", true);
            render();
        }
    });
    // Deletes a node, or resets the view on empty graph.
    canvas.on("dblclick", |e| {
        let plot = Plot::now();
        match plot.hit(e.f64("clientX") - plot.left, e.f64("clientY") - plot.top) {
            Some(node) => delete(&node),
            None => reset_view(),
        }
    });
    doc().on("pointerdown", move |e| {
        let target = e.get("target");
        if target != canvas && !id("eqDotTypeMenu").call("contains", args![&target]).truthy() {
            close_menu();
        }
    });
    doc().on("keydown", |e| {
        let key = e.str("key");
        if key == "Escape" {
            close_menu();
        }
        if key != "Delete" && key != "Backspace" || drag().bool("active") {
            return;
        }
        let Some(node) = hovered() else { return };
        if !e.get("target").call("closest", args!["input, select, textarea"]).some() {
            e.call("preventDefault", &[]);
            delete(&node);
        }
    });
}
