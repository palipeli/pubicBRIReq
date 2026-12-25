//! PEQ/APO edit handlers ported from `js/peq-workbench.js` (R7):
//! `window.updatePeqBand/stepPeqGain/resetPeqBand/changePeqChannel/
//! toggleSectionEnabled/renameSection/removePipelineStage` and the APO
//! handlers, plus the lexical helpers other scripts call bare
//! (`renderPeqWorkbench`, `preserveScrollDuringStructuralRender`,
//! `syncPeqBandRowDomInPlace`, `findMainCorrectionsRange`,
//! `allocateMainCorrectionsBand`, `rollbackMainCorrectionsAllocation`,
//! `getMainCorrectionsActiveHandles`, `evalSingleBandResponseGrid`),
//! registered on `window` from Rust. State authority remains the JS
//! `state` object, reached through `window.__peqBridge` (defined in
//! js/ash-worker-pool.js); recalculation/visual sync call the existing
//! global JS functions. This module is what allows deleting
//! js/peq-workbench.js once gated (APO island + handlers + oracle).

use wasm_bindgen::prelude::*;
use web_sys::{Document, Element, HtmlElement, HtmlInputElement, Window};

use crate::dom;
use crate::peq::{is_no_gain, stepped_gain, DEFAULT_15_BAND_FREQS};

// ---------------------------------------------------------------------------
// JS value helpers.
// ---------------------------------------------------------------------------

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

fn call_window(window: &Window, name: &str, args: &[JsValue]) -> Option<JsValue> {
    dom::call_method(&dom::window_js(window), name, args)
}

fn call_fn(f: &JsValue, args: &[JsValue]) -> Option<JsValue> {
    if !f.is_function() {
        return None;
    }
    let func: js_sys::Function = f.clone().unchecked_into();
    match args.len() {
        0 => func.call0(&JsValue::UNDEFINED).ok(),
        1 => func.call1(&JsValue::UNDEFINED, &args[0]).ok(),
        2 => func.call2(&JsValue::UNDEFINED, &args[0], &args[1]).ok(),
        _ => None,
    }
}

fn obj_get(o: &JsValue, key: &str) -> JsValue {
    dom::reflect_get(o, key)
}

fn obj_set(o: &JsValue, key: &str, val: &JsValue) {
    dom::reflect_set(o, key, val);
}

fn is_object(v: &JsValue) -> bool {
    v.clone().dyn_into::<js_sys::Object>().is_ok()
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

fn js_num(v: &JsValue) -> f64 {
    if let Some(n) = v.as_f64() {
        return n;
    }
    if let Some(b) = v.as_bool() {
        return if b { 1.0 } else { 0.0 };
    }
    if let Some(s) = v.as_string() {
        let t = s.trim();
        if t.is_empty() {
            return 0.0;
        }
        return t.parse::<f64>().unwrap_or(f64::NAN);
    }
    if v.is_null() {
        return 0.0;
    }
    f64::NAN
}

/// JS `Number(x) || def` (0 and NaN fall through).
fn num_or(v: &JsValue, def: f64) -> f64 {
    let n = js_num(v);
    if n == 0.0 || n.is_nan() {
        def
    } else {
        n
    }
}

fn js_str(v: &JsValue) -> String {
    v.as_string().unwrap_or_default()
}

fn js_round(x: f64) -> f64 {
    (x + 0.5).floor()
}

fn new_obj() -> JsValue {
    js_sys::Object::new().into()
}

fn get_preset(window: &Window) -> Option<JsValue> {
    let v = call_bridge(window, "getPresetObject", &[])?;
    if v.is_null() || v.is_undefined() {
        None
    } else {
        Some(v)
    }
}

fn get_pipeline(preset: &JsValue) -> Option<JsValue> {
    let p = obj_get(preset, "pipeline");
    if js_sys::Array::is_array(&p) {
        Some(p)
    } else {
        None
    }
}

fn arr_len(a: &JsValue) -> usize {
    obj_get(a, "length").as_f64().unwrap_or(0.0).max(0.0) as usize
}

fn arr_get(a: &JsValue, i: usize) -> JsValue {
    dom::reflect_get(a, &i.to_string())
}

fn stage_at(pipe: &JsValue, idx: usize) -> Option<JsValue> {
    let s = arr_get(pipe, idx);
    if s.is_null() || s.is_undefined() {
        None
    } else {
        Some(s)
    }
}

fn params_of(stage: &JsValue, create: bool) -> Option<JsValue> {
    let p = obj_get(stage, "parameters");
    if is_object(&p) {
        return Some(p);
    }
    if create {
        let o = new_obj();
        obj_set(stage, "parameters", &o);
        Some(o)
    } else {
        None
    }
}

fn json_clone(window: &Window, v: &JsValue) -> JsValue {
    let json = dom::reflect_get(&dom::window_js(window), "JSON");
    let text = dom::call_method(&json, "stringify", &[v.clone()])
        .and_then(|x| x.as_string())
        .unwrap_or_else(|| "{}".to_string());
    dom::call_method(&json, "parse", &[JsValue::from_str(&text)]).unwrap_or_else(|| new_obj())
}

/// normalizePeqStageParameters on a live stage object (JS semantics).
fn normalize_stage(window: &Window, stage: &JsValue) {
    let Some(p) = params_of(stage, true) else { return };
    if obj_get(&p, "mg").as_f64().is_none() {
        obj_set(&p, "mg", &JsValue::from(0));
    }
    for b in 0..15 {
        let fk = format!("f{b}");
        if obj_get(&p, &fk).as_f64().is_none() {
            obj_set(&p, &fk, &JsValue::from_f64(DEFAULT_15_BAND_FREQS[b]));
        }
        let gk = format!("g{b}");
        if obj_get(&p, &gk).as_f64().is_none() {
            obj_set(&p, &gk, &JsValue::from(0));
        }
        let qk = format!("q{b}");
        if obj_get(&p, &qk).as_f64().is_none() {
            obj_set(&p, &qk, &JsValue::from(1));
        }
        let tk = format!("t{b}");
        if obj_get(&p, &tk).as_string().is_none() {
            obj_set(&p, &tk, &JsValue::from_str("pk"));
        }
        let ek = format!("e{b}");
        if obj_get(&p, &ek).as_bool().is_none() {
            obj_set(&p, &ek, &JsValue::from_bool(false));
        }
    }
    if !js_truthy(&obj_get(stage, "_origParams")) {
        let snap = json_clone(window, &p);
        obj_set(stage, "_origParams", &snap);
    }
}

fn new_peq_stage(window: &Window) -> JsValue {
    let stage = new_obj();
    obj_set(&stage, "name", &JsValue::from_str("15Band PEQ"));
    obj_set(&stage, "enabled", &JsValue::from_bool(true));
    let p = new_obj();
    obj_set(&p, "mg", &JsValue::from(0));
    obj_set(&stage, "parameters", &p);
    normalize_stage(window, &stage);
    stage
}

fn new_section_stage(cm: &str) -> JsValue {
    let stage = new_obj();
    obj_set(&stage, "name", &JsValue::from_str("Section"));
    obj_set(&stage, "enabled", &JsValue::from_bool(true));
    let p = new_obj();
    obj_set(&p, "cm", &JsValue::from_str(cm));
    obj_set(&stage, "parameters", &p);
    stage
}

fn recalc(window: &Window) {
    let _ = call_window(window, "recalculateAll", &[]);
}

fn sync_visuals(window: &Window) {
    let _ = call_window(window, "syncSlotCardVisuals", &[]);
}

fn render_peq(window: &Window) {
    let _ = call_window(window, "renderPeqWorkbench", &[]);
}

fn style_get(el: &Element, prop: &str) -> String {
    match el.clone().dyn_into::<HtmlElement>() {
        Ok(html) => html.style().get_property_value(prop).unwrap_or_default(),
        Err(_) => String::new(),
    }
}

fn style_set(el: &Element, prop: &str, val: &str) {
    if let Ok(html) = el.clone().dyn_into::<HtmlElement>() {
        let _ = html.style().set_property(prop, val);
    }
}

/// preserveScrollDuringStructuralRender core.
fn preserve_with(window: &Window, f: impl FnOnce(&Window)) {
    let win_x = window.scroll_x().unwrap_or(0.0);
    let win_y = window.scroll_y().unwrap_or(0.0);
    let doc = window.document();
    let container = doc.as_ref().and_then(|d| dom::by_id(d, "effeTuneWorkbenchContainer"));
    let prev_min = container
        .as_ref()
        .map(|c| style_get(c, "min-height"))
        .unwrap_or_default();
    if let Some(c) = &container {
        if let Ok(html) = c.clone().dyn_into::<HtmlElement>() {
            style_set(c, "min-height", &format!("{}px", html.offset_height()));
        }
    }
    f(window);
    let _ = window.scroll_to_with_x_and_y(win_x, win_y);
    if let Some(c) = container {
        let w2 = window.clone();
        dom::set_timeout(window, 16, move || {
            style_set(&c, "min-height", &prev_min);
            let _ = w2.scroll_to_with_x_and_y(win_x, win_y);
        });
    }
}

fn structural_render_peq(window: &Window) {
    sync_visuals(window);
    preserve_with(window, |w| {
        let _ = call_window(w, "renderUtilityPipelineList", &[]);
        render_peq(w);
    });
}

// ---------------------------------------------------------------------------
// In-place row sync (syncPeqBandRowDomInPlace).
// ---------------------------------------------------------------------------

fn sync_row(window: &Window, stage_idx: usize, band_idx: usize) {
    let Some(preset) = get_preset(window) else { return };
    let Some(pipe) = get_pipeline(&preset) else { return };
    let Some(stage) = stage_at(&pipe, stage_idx) else { return };
    let Some(p) = params_of(&stage, false) else { return };
    let enabled = js_truthy(&obj_get(&p, &format!("e{band_idx}")));
    let ftype = {
        let t = obj_get(&p, &format!("t{band_idx}"));
        let s = t.as_string().filter(|x| !x.is_empty()).unwrap_or_else(|| "pk".to_string());
        s.to_lowercase()
    };
    let no_gain = is_no_gain(&ftype);
    let Some(doc) = window.document() else { return };
    let active_js = doc.active_element().map(|e| dom::js_value_of(&e));
    let is_active = |el: &Element| -> bool {
        active_js
            .as_ref()
            .map(|a| a == &dom::js_value_of(el))
            .unwrap_or(false)
    };
    let set_val = |el: &Element, text: &str| {
        let elj = dom::js_value_of(el);
        if dom::str_prop(&elj, "value") != text {
            dom::reflect_set(&elj, "value", &JsValue::from_str(text));
        }
    };
    if let Some(row) = dom::by_id(&doc, &format!("peq-row-{stage_idx}-{band_idx}")) {
        let cls = if enabled {
            "bg-white/[0.03] hover:bg-white/[0.07] transition"
        } else {
            "bg-transparent opacity-50 hover:bg-white/[0.07] transition"
        };
        let _ = row.set_attribute("class", cls);
    }
    if let Some(en) = dom::by_id(&doc, &format!("peq-en-{stage_idx}-{band_idx}")) {
        if let Ok(input) = en.dyn_into::<HtmlInputElement>() {
            if input.checked() != enabled {
                input.set_checked(enabled);
            }
        }
    }
    if let Some(tel) = dom::by_id(&doc, &format!("peq-type-{stage_idx}-{band_idx}")) {
        set_val(&tel, &ftype);
    }
    if let Some(fel) = dom::by_id(&doc, &format!("peq-freq-{stage_idx}-{band_idx}")) {
        if !is_active(&fel) {
            let raw = obj_get(&p, &format!("f{band_idx}"));
            let fv = js_num(&raw);
            let text = if !fv.is_finite() {
                "NaN".to_string()
            } else if fv.fract() == 0.0 {
                format!("{:.0}", fv)
            } else {
                format!("{fv:.1}")
            };
            set_val(&fel, &text);
        }
    }
    if let Some(gel) = dom::by_id(&doc, &format!("peq-gain-{stage_idx}-{band_idx}")) {
        let gelj = dom::js_value_of(&gel);
        dom::reflect_set(&gelj, "disabled", &JsValue::from_bool(no_gain));
        if !is_active(&gel) {
            let gv = js_num(&obj_get(&p, &format!("g{band_idx}")));
            set_val(&gel, &format!("{gv:.2}"));
        }
    }
    if let Some(qel) = dom::by_id(&doc, &format!("peq-q-{stage_idx}-{band_idx}")) {
        if !is_active(&qel) {
            let qv = js_num(&obj_get(&p, &format!("q{band_idx}")));
            set_val(&qel, &format!("{qv:.3}"));
        }
    }
    let mut active_count = 0usize;
    for b in 0..15 {
        if js_truthy(&obj_get(&p, &format!("e{b}"))) {
            active_count += 1;
        }
    }
    if let Some(badge) = dom::by_id(&doc, &format!("peq-active-count-{stage_idx}")) {
        badge.set_text_content(Some(&format!("{active_count} / 15 Filters Active")));
    }
}

// ---------------------------------------------------------------------------
// Band/stage handlers.
// ---------------------------------------------------------------------------

fn update_band(window: &Window, stage_idx: usize, band_idx: usize, field: &str, val: &JsValue) {
    let Some(preset) = get_preset(window) else { return };
    let Some(pipe) = get_pipeline(&preset) else { return };
    let Some(stage) = stage_at(&pipe, stage_idx) else { return };
    let Some(p) = params_of(&stage, true) else { return };
    match field {
        "e" => obj_set(&p, &format!("e{band_idx}"), &JsValue::from_bool(js_truthy(val))),
        "t" => {
            let s = js_str(val);
            let s = if s.is_empty() { "pk".to_string() } else { s.to_lowercase() };
            obj_set(&p, &format!("t{band_idx}"), &JsValue::from_str(&s));
        }
        "f" => {
            let v = js_num(val);
            if v.is_finite() && v > 0.0 {
                obj_set(&p, &format!("f{band_idx}"), &JsValue::from_f64(v.clamp(1.0, 24000.0)));
            }
        }
        "g" => {
            let v = js_num(val);
            if v.is_finite() {
                obj_set(&p, &format!("g{band_idx}"), &JsValue::from_f64(v.clamp(-48.0, 48.0)));
            }
        }
        "q" => {
            let v = js_num(val);
            if v.is_finite() && v > 0.0 {
                obj_set(&p, &format!("q{band_idx}"), &JsValue::from_f64(v.clamp(0.05, 50.0)));
            }
        }
        _ => {}
    }
    sync_row(window, stage_idx, band_idx);
    recalc(window);
}

fn step_gain(window: &Window, stage_idx: usize, band_idx: usize, delta: f64) {
    let Some(preset) = get_preset(window) else { return };
    let Some(pipe) = get_pipeline(&preset) else { return };
    let Some(stage) = stage_at(&pipe, stage_idx) else { return };
    let Some(p) = params_of(&stage, true) else { return };
    let cur = num_or(&obj_get(&p, &format!("g{band_idx}")), 0.0);
    obj_set(&p, &format!("g{band_idx}"), &JsValue::from_f64(stepped_gain(cur, delta)));
    obj_set(&p, &format!("e{band_idx}"), &JsValue::from_bool(true));
    sync_row(window, stage_idx, band_idx);
    recalc(window);
}

fn reset_band(window: &Window, stage_idx: usize, band_idx: usize) {
    let Some(preset) = get_preset(window) else { return };
    let Some(pipe) = get_pipeline(&preset) else { return };
    let Some(stage) = stage_at(&pipe, stage_idx) else { return };
    let Some(p) = params_of(&stage, true) else { return };
    let orig = obj_get(&stage, "_origParams");
    if js_truthy(&orig) {
        for k in ["f", "g", "q", "t", "e"] {
            let v = obj_get(&orig, &format!("{k}{band_idx}"));
            obj_set(&p, &format!("{k}{band_idx}"), &v);
        }
    } else {
        obj_set(&p, &format!("f{band_idx}"), &JsValue::from_f64(DEFAULT_15_BAND_FREQS[band_idx]));
        obj_set(&p, &format!("g{band_idx}"), &JsValue::from(0));
        obj_set(&p, &format!("q{band_idx}"), &JsValue::from(1));
        obj_set(&p, &format!("t{band_idx}"), &JsValue::from_str("pk"));
        obj_set(&p, &format!("e{band_idx}"), &JsValue::from_bool(false));
    }
    sync_row(window, stage_idx, band_idx);
    recalc(window);
}

fn change_channel(window: &Window, stage_idx: usize, new_ch: &str) {
    let Some(preset) = get_preset(window) else { return };
    let Some(pipe) = get_pipeline(&preset) else { return };
    let Some(stage) = stage_at(&pipe, stage_idx) else { return };
    if new_ch == "L" || new_ch == "R" {
        obj_set(&stage, "channel", &JsValue::from_str(new_ch));
    } else {
        if let Ok(obj) = stage.clone().dyn_into::<js_sys::Object>() {
            let _ = js_sys::Reflect::delete_property(&obj, &JsValue::from_str("channel"));
        }
    }
    preserve_with(window, |w| render_peq(w));
    recalc(window);
}

fn toggle_section(window: &Window, section_idx: usize, checked: bool) {
    let Some(preset) = get_preset(window) else { return };
    let Some(pipe) = get_pipeline(&preset) else { return };
    let Some(stage) = stage_at(&pipe, section_idx) else { return };
    obj_set(&stage, "enabled", &JsValue::from_bool(checked));
    recalc(window);
}

fn rename_section(window: &Window, section_idx: usize, new_name: &str) {
    let Some(preset) = get_preset(window) else { return };
    let Some(pipe) = get_pipeline(&preset) else { return };
    let Some(stage) = stage_at(&pipe, section_idx) else { return };
    if params_of(&stage, true).is_none() {
        return;
    }
    let p = params_of(&stage, false).unwrap();
    let trimmed = new_name.trim();
    obj_set(&p, "cm", &JsValue::from_str(if trimmed.is_empty() { "Section" } else { trimmed }));
}

fn remove_stage(window: &Window, stage_idx: usize) {
    let Some(preset) = get_preset(window) else { return };
    let Some(pipe) = get_pipeline(&preset) else { return };
    let _ = dom::call_method(&pipe, "splice", &[JsValue::from(stage_idx as u32), JsValue::from(1u32)]);
    sync_visuals(window);
    preserve_with(window, |w| {
        let _ = call_window(w, "renderUtilityPipelineList", &[]);
        render_peq(w);
    });
    recalc(window);
}

// ---------------------------------------------------------------------------
// APO handlers.
// ---------------------------------------------------------------------------

fn get_apo(window: &Window) -> Option<JsValue> {
    let v = call_bridge(window, "getApoObject", &[])?;
    if v.is_null() || v.is_undefined() { None } else { Some(v) }
}

fn toggle_apo(window: &Window, checked: bool) {
    if let Some(apo) = get_apo(window) {
        obj_set(&apo, "enabled", &JsValue::from_bool(checked));
        recalc(window);
    }
}

fn update_apo_preamp(window: &Window, val: f64) {
    if !val.is_finite() {
        return;
    }
    if let Some(apo) = get_apo(window) {
        obj_set(&apo, "preampDb", &JsValue::from_f64(val));
        sync_visuals(window);
        recalc(window);
    }
}

fn add_apo_filter(window: &Window) {
    let Some(apo) = get_apo(window) else { return };
    let filters = obj_get(&apo, "filters");
    if !js_sys::Array::is_array(&filters) {
        return;
    }
    let f = new_obj();
    obj_set(&f, "id", &JsValue::from_str(&format!("apo_{}", js_sys::Date::now() as i64)));
    obj_set(&f, "enabled", &JsValue::from_bool(true));
    obj_set(&f, "type", &JsValue::from_str("pk"));
    obj_set(&f, "f0", &JsValue::from(1000));
    obj_set(&f, "gainDb", &JsValue::from_f64(0.0));
    obj_set(&f, "q", &JsValue::from_f64(1.41));
    obj_set(&f, "channel", &JsValue::from_str("BOTH"));
    let _ = dom::call_method(&filters, "push", &[f]);
    sync_visuals(window);
    preserve_with(window, |w| render_peq(w));
    recalc(window);
}

fn update_apo_filter(window: &Window, idx: usize, field: &str, val: &JsValue) {
    let Some(apo) = get_apo(window) else { return };
    let filters = obj_get(&apo, "filters");
    if !js_sys::Array::is_array(&filters) || idx >= arr_len(&filters) {
        return;
    }
    let f = arr_get(&filters, idx);
    match field {
        "enabled" => obj_set(&f, "enabled", &JsValue::from_bool(js_truthy(val))),
        "channel" => obj_set(&f, "channel", val),
        "type" => obj_set(&f, "type", val),
        "f0" => {
            let v = js_num(val);
            if v.is_finite() && v > 0.0 {
                obj_set(&f, "f0", &JsValue::from_f64(v));
            }
        }
        "gainDb" => {
            let v = js_num(val);
            if v.is_finite() {
                obj_set(&f, "gainDb", &JsValue::from_f64(v));
            }
        }
        "q" => {
            let v = js_num(val);
            if v.is_finite() && v > 0.0 {
                obj_set(&f, "q", &JsValue::from_f64(v));
            }
        }
        _ => {}
    }
    if let Some(doc) = window.document() {
        if let Some(row) = dom::by_id(&doc, &format!("apo-row-{idx}")) {
            let enabled = js_truthy(&obj_get(&f, "enabled"));
            let _ = row.set_attribute("class", if enabled { "" } else { "opacity-55" });
        }
    }
    recalc(window);
}

fn remove_apo_filter(window: &Window, idx: usize) {
    let Some(apo) = get_apo(window) else { return };
    let filters = obj_get(&apo, "filters");
    if !js_sys::Array::is_array(&filters) {
        return;
    }
    let _ = dom::call_method(&filters, "splice", &[JsValue::from(idx as u32), JsValue::from(1u32)]);
    sync_visuals(window);
    preserve_with(window, |w| render_peq(w));
    recalc(window);
}

// ---------------------------------------------------------------------------
// Main Corrections range / allocation / handles / single-band eval.
// ---------------------------------------------------------------------------

fn is_mc_section(stage: &JsValue) -> bool {
    if js_str(&obj_get(stage, "name")) != "Section" {
        return false;
    }
    let cm = obj_get(stage, "parameters");
    let title = if is_object(&cm) {
        obj_get(&cm, "cm")
    } else {
        JsValue::UNDEFINED
    };
    let t = title.as_string().unwrap_or_default().trim().to_lowercase();
    t == "main corrections" || t == "main correction"
}

fn find_range(pipe: &JsValue) -> Option<(usize, usize, usize)> {
    let n = arr_len(pipe);
    let mut section_idx = None;
    for i in 0..n {
        if is_mc_section(&arr_get(pipe, i)) {
            section_idx = Some(i);
            break;
        }
    }
    let section_idx = section_idx?;
    let mut end_idx = n;
    for i in (section_idx + 1)..n {
        if js_str(&obj_get(&arr_get(pipe, i), "name")) == "Section" {
            end_idx = i;
            break;
        }
    }
    Some((section_idx, section_idx + 1, end_idx))
}

fn range_obj(range: Option<(usize, usize, usize)>) -> JsValue {
    match range {
        None => JsValue::NULL,
        Some((s, st, e)) => {
            let o = new_obj();
            obj_set(&o, "sectionIdx", &JsValue::from(s as u32));
            obj_set(&o, "startIdx", &JsValue::from(st as u32));
            obj_set(&o, "endIdx", &JsValue::from(e as u32));
            o
        }
    }
}

fn allocate_band(window: &Window, initial_freq: f64) -> JsValue {
    let mut created_preset = false;
    let preset = match get_preset(window) {
        Some(p) => p,
        None => {
            created_preset = true;
            let p = new_obj();
            obj_set(&p, "name", &JsValue::from_str("Custom EffeTune Preset"));
            obj_set(&p, "pipeline", &js_sys::Array::new().into());
            let _ = call_bridge(window, "setPresetObject", &[p.clone()]);
            let _ = call_bridge(window, "setPresetFileName", &[JsValue::from_str("Custom EffeTune Preset")]);
            p
        }
    };
    let pipe = match get_pipeline(&preset) {
        Some(p) => p,
        None => {
            let a: JsValue = js_sys::Array::new().into();
            obj_set(&preset, "pipeline", &a);
            a
        }
    };
    let mut created_section: i32 = -1;
    let mut created_peq: i32 = -1;
    let range = match find_range(&pipe) {
        Some(r) => {
            if let Some(section) = stage_at(&pipe, r.0) {
                obj_set(&section, "enabled", &JsValue::from_bool(true));
            }
            r
        }
        None => {
            let idx = arr_len(&pipe);
            let section = new_section_stage("Main Corrections");
            let _ = dom::call_method(&pipe, "push", &[section]);
            created_section = idx as i32;
            (idx, idx + 1, idx + 1)
        }
    };
    let mut stereo: Vec<usize> = Vec::new();
    for i in range.1..range.2.min(arr_len(&pipe)) {
        let st = arr_get(&pipe, i);
        let name = js_str(&obj_get(&st, "name"));
        let ch = js_str(&obj_get(&st, "channel"));
        if (name == "15Band PEQ" || name == "PEQ") && ch != "L" && ch != "R" {
            normalize_stage(window, &st);
            stereo.push(i);
        }
    }
    let mut chosen: Option<(usize, usize)> = None;
    for &s_idx in &stereo {
        let Some(st) = stage_at(&pipe, s_idx) else { continue };
        let Some(p) = params_of(&st, false) else { continue };
        for b in 0..15 {
            if !js_truthy(&obj_get(&p, &format!("e{b}"))) {
                chosen = Some((s_idx, b));
                break;
            }
        }
        if chosen.is_some() {
            break;
        }
    }
    if chosen.is_none() {
        for &s_idx in &stereo {
            let Some(st) = stage_at(&pipe, s_idx) else { continue };
            let Some(p) = params_of(&st, false) else { continue };
            for b in 0..15 {
                let t = obj_get(&p, &format!("t{b}"))
                    .as_string()
                    .filter(|s| !s.is_empty())
                    .unwrap_or_else(|| "pk".to_string())
                    .to_lowercase();
                if t == "pk" && num_or(&obj_get(&p, &format!("g{b}")), 0.0).abs() < 1e-4 {
                    chosen = Some((s_idx, b));
                    break;
                }
            }
            if chosen.is_some() {
                break;
            }
        }
    }
    if chosen.is_none() {
        let insert_at = range.2;
        let new_peq = new_peq_stage(window);
        let _ = dom::call_method(
            &pipe,
            "splice",
            &[JsValue::from(insert_at as u32), JsValue::from(0u32), new_peq],
        );
        created_peq = insert_at as i32;
        chosen = Some((insert_at, 0));
    }
    let (chosen_stage, chosen_band) = chosen.expect("allocation always chooses");
    let stage = stage_at(&pipe, chosen_stage).expect("stage exists");
    let prev_enabled = obj_get(&stage, "enabled");
    obj_set(&stage, "enabled", &JsValue::from_bool(true));
    let p = params_of(&stage, true).expect("params");
    let prev_band = new_obj();
    for k in ["e", "t", "f", "g", "q"] {
        let v = obj_get(&p, &format!("{k}{chosen_band}"));
        obj_set(&prev_band, k, &v);
    }
    let clamped = initial_freq.clamp(20.0, 20000.0);
    let clean = if clamped < 100.0 {
        js_round(clamped * 2.0) / 2.0
    } else {
        js_round(clamped)
    };
    obj_set(&p, &format!("e{chosen_band}"), &JsValue::from_bool(true));
    obj_set(&p, &format!("t{chosen_band}"), &JsValue::from_str("pk"));
    obj_set(&p, &format!("f{chosen_band}"), &JsValue::from_f64(clean));
    obj_set(&p, &format!("g{chosen_band}"), &JsValue::from_f64(0.0));
    obj_set(&p, &format!("q{chosen_band}"), &JsValue::from_f64(1.41));

    let structural = created_preset || created_section >= 0 || created_peq >= 0;
    if structural {
        sync_visuals(window);
        preserve_with(window, |w| {
            let _ = call_window(w, "renderUtilityPipelineList", &[]);
            render_peq(w);
        });
    } else {
        sync_row(window, chosen_stage, chosen_band);
    }
    let snapshot = new_obj();
    obj_set(&snapshot, "createdPreset", &JsValue::from_bool(created_preset));
    obj_set(&snapshot, "createdSectionIdx", &JsValue::from(created_section));
    obj_set(&snapshot, "createdPeqIdx", &JsValue::from(created_peq));
    obj_set(&snapshot, "prevStageEnabled", &prev_enabled);
    obj_set(&snapshot, "prevBand", &prev_band);
    let out = new_obj();
    obj_set(&out, "stageIdx", &JsValue::from(chosen_stage as u32));
    obj_set(&out, "bandIdx", &JsValue::from(chosen_band as u32));
    obj_set(&out, "snapshot", &snapshot);
    out
}

fn rollback_allocation(window: &Window, stage_idx: usize, band_idx: usize, snapshot: &JsValue) {
    if snapshot.is_null() || snapshot.is_undefined() || get_preset(window).is_none() {
        return;
    }
    if js_truthy(&obj_get(snapshot, "createdPreset")) {
        let _ = call_bridge(window, "setPresetObject", &[JsValue::NULL]);
        let _ = call_bridge(window, "setPresetFileName", &[JsValue::from_str("")]);
        sync_visuals(window);
        preserve_with(window, |w| {
            let _ = call_window(w, "renderUtilityPipelineList", &[]);
            render_peq(w);
        });
        recalc(window);
        return;
    }
    let preset = get_preset(window).unwrap();
    let Some(pipe) = get_pipeline(&preset) else { return };
    let created_peq = obj_get(snapshot, "createdPeqIdx").as_f64().unwrap_or(-1.0) as i32;
    let created_section = obj_get(snapshot, "createdSectionIdx").as_f64().unwrap_or(-1.0) as i32;
    let peq_removed = if created_peq >= 0 {
        let at = arr_get(&pipe, created_peq as usize);
        if !at.is_null() && !at.is_undefined() {
            let _ = dom::call_method(
                &pipe,
                "splice",
                &[JsValue::from(created_peq as u32), JsValue::from(1u32)],
            );
            true
        } else {
            false
        }
    } else {
        false
    };
    if !peq_removed {
        if let Some(st) = stage_at(&pipe, stage_idx) {
            let prev_enabled = obj_get(snapshot, "prevStageEnabled");
            obj_set(&st, "enabled", &prev_enabled);
            if let Some(p) = params_of(&st, true) {
                let prev_band = obj_get(snapshot, "prevBand");
                for k in ["e", "t", "f", "g", "q"] {
                    let v = obj_get(&prev_band, k);
                    obj_set(&p, &format!("{k}{band_idx}"), &v);
                }
            }
        }
    }
    if created_section >= 0 {
        let at = arr_get(&pipe, created_section as usize);
        if !at.is_null() && !at.is_undefined() {
            let _ = dom::call_method(
                &pipe,
                "splice",
                &[JsValue::from(created_section as u32), JsValue::from(1u32)],
            );
        }
    }
    sync_visuals(window);
    preserve_with(window, |w| {
        let _ = call_window(w, "renderUtilityPipelineList", &[]);
        render_peq(w);
    });
    recalc(window);
}

fn state_num(window: &Window, key: &str) -> f64 {
    call_bridge(window, "getStateValue", &[JsValue::from_str(key)])
        .map(|v| js_num(&v))
        .unwrap_or(f64::NAN)
}

fn active_handles(window: &Window, pad: &JsValue, plot_w: f64, plot_h: f64) -> JsValue {
    let out = js_sys::Array::new();
    let out_js: JsValue = out.clone().into();
    let Some(preset) = get_preset(window) else { return out_js };
    let Some(pipe) = get_pipeline(&preset) else { return out_js };
    let Some(range) = find_range(&pipe) else { return out_js };
    let Some(computed) = call_bridge(window, "getComputedObject", &[]) else {
        return out_js;
    };
    if computed.is_null() || computed.is_undefined() {
        return out_js;
    }
    if let Some(section) = stage_at(&pipe, range.0) {
        if obj_get(&section, "enabled").as_bool() == Some(false) {
            return out_js;
        }
    }
    let f_min = state_num(window, "fMin");
    let f_max = state_num(window, "fMax");
    let y_min = state_num(window, "yMin");
    let y_max = state_num(window, "yMax");
    let pad_left = obj_get(pad, "left").as_f64().unwrap_or(0.0);
    let pad_top = obj_get(pad, "top").as_f64().unwrap_or(0.0);
    let log_min = f_min.log10();
    let log_max = f_max.log10();
    let grid_len = call_bridge(window, "getFreqGrid", &[])
        .map(|g| obj_get(&g, "length").as_f64().unwrap_or(1024.0) as i64)
        .unwrap_or(1024);
    let final_l = obj_get(&computed, "finalL");
    let final_r = obj_get(&computed, "finalR");
    for i in range.1..range.2.min(arr_len(&pipe)) {
        let st = arr_get(&pipe, i);
        if !js_truthy(&obj_get(&st, "enabled")) {
            continue;
        }
        let name = js_str(&obj_get(&st, "name"));
        let ch = js_str(&obj_get(&st, "channel"));
        if (name != "15Band PEQ" && name != "PEQ") || ch == "L" || ch == "R" {
            continue;
        }
        let empty = new_obj();
        let p = obj_get(&st, "parameters");
        let p = if is_object(&p) { p } else { empty };
        for b in 0..15 {
            if !js_truthy(&obj_get(&p, &format!("e{b}"))) {
                continue;
            }
            let f0 = num_or(&obj_get(&p, &format!("f{b}")), 1000.0);
            if f0 < f_min || f0 > f_max {
                continue;
            }
            let g0 = num_or(&obj_get(&p, &format!("g{b}")), 0.0);
            let q0 = num_or(&obj_get(&p, &format!("q{b}")), 1.0);
            let t0 = obj_get(&p, &format!("t{b}"))
                .as_string()
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| "pk".to_string())
                .to_lowercase();
            let mut idx = ((f0 / 20.0).ln() / 1000f64.ln() * (grid_len - 1) as f64).round() as i64;
            idx = idx.clamp(0, grid_len - 1);
            let curve_db = 0.5
                * (obj_get(&final_l, &idx.to_string()).as_f64().unwrap_or(f64::NAN)
                    + obj_get(&final_r, &idx.to_string()).as_f64().unwrap_or(f64::NAN));
            let x = pad_left + ((f0.log10() - log_min) / (log_max - log_min)) * plot_w;
            let y = pad_top + ((y_max - curve_db) / (y_max - y_min)) * plot_h;
            let h = new_obj();
            obj_set(&h, "stageIdx", &JsValue::from(i as u32));
            obj_set(&h, "bandIdx", &JsValue::from(b as u32));
            obj_set(&h, "f0", &JsValue::from_f64(f0));
            obj_set(&h, "g0", &JsValue::from_f64(g0));
            obj_set(&h, "q0", &JsValue::from_f64(q0));
            obj_set(&h, "t0", &JsValue::from_str(&t0));
            obj_set(&h, "x", &JsValue::from_f64(x));
            obj_set(&h, "y", &JsValue::from_f64(y));
            obj_set(&h, "curveDb", &JsValue::from_f64(curve_db));
            out.push(&h);
        }
    }
    out_js
}

fn eval_single_band(window: &Window, stage_idx: usize, band_idx: usize) -> Result<JsValue, JsValue> {
    let err = |msg: &str| -> JsValue { js_sys::Error::new(msg).into() };
    let Some(preset) = get_preset(window) else { return Ok(JsValue::NULL) };
    let Some(pipe) = get_pipeline(&preset) else { return Ok(JsValue::NULL) };
    let Some(stage) = stage_at(&pipe, stage_idx) else { return Ok(JsValue::NULL) };
    let Some(p) = params_of(&stage, false) else { return Ok(JsValue::NULL) };
    let fs_raw = state_num(window, "sampleRate");
    let fs = if fs_raw == 0.0 || fs_raw.is_nan() { 48000.0 } else { fs_raw };
    let raw_type = obj_get(&p, &format!("t{band_idx}"))
        .as_string()
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "pk".to_string())
        .to_lowercase();
    let gain_val = if is_no_gain(&raw_type) {
        0.0
    } else {
        num_or(&obj_get(&p, &format!("g{band_idx}")), 0.0)
    };
    let coeffs = call_window(
        window,
        "computeBiquadCoeffs",
        &[
            JsValue::from_str(&raw_type),
            JsValue::from_f64(num_or(&obj_get(&p, &format!("f{band_idx}")), 1000.0)),
            JsValue::from_f64(gain_val),
            JsValue::from_f64(num_or(&obj_get(&p, &format!("q{band_idx}")), 1.0)),
            JsValue::from_f64(fs),
        ],
    )
    .ok_or_else(|| err("ash-core unavailable (band response grid)"))?;
    let freq_grid = call_bridge(window, "getFreqGrid", &[]).ok_or_else(|| err("freq grid unavailable"))?;
    let grid_len = obj_get(&freq_grid, "length").as_f64().unwrap_or(0.0) as u32;
    let out = js_sys::Float64Array::new_with_length(grid_len);
    let out_js: JsValue = out.clone().into();
    let ok = call_window(
        window,
        "evalBiquadGridDbFreqsWasm",
        &[
            coeffs,
            freq_grid,
            JsValue::from_f64(fs),
            out_js.clone(),
            JsValue::from_bool(false),
        ],
    )
    .map(|v| v.as_bool() == Some(true))
    .unwrap_or(false);
    if ok {
        Ok(out_js)
    } else {
        Err(err("ash-core unavailable (band response grid)"))
    }
}

// ---------------------------------------------------------------------------
// Registration.
// ---------------------------------------------------------------------------

fn reg(window: &Window, name: &str, f: JsValue) {
    dom::reflect_set(&dom::window_js(window), name, &f);
}

pub fn init(window: &Window) -> bool {
    let b = bridge(window);
    if b.is_null() || b.is_undefined() {
        return false;
    }
    // renderPeqWorkbench: island structural refresh.
    {
        let w = window.clone();
        let cb = Closure::wrap(Box::new(move || {
            let wj = dom::window_js(&w);
            let f = dom::reflect_get(&wj, "__peqIslandRefresh");
            if f.is_function() {
                let _ = call_fn(&f, &[]);
            }
        }) as Box<dyn FnMut()>);
        let v: JsValue = cb.as_ref().unchecked_ref::<js_sys::Function>().clone().into();
        reg(window, "renderPeqWorkbench", v);
        cb.forget();
    }
    // preserveScrollDuringStructuralRender(fn)
    {
        let w = window.clone();
        let cb = Closure::wrap(Box::new(move |f: JsValue| {
            preserve_with(&w, |_| {
                let _ = call_fn(&f, &[]);
            });
            JsValue::UNDEFINED
        }) as Box<dyn FnMut(JsValue) -> JsValue>);
        let v: JsValue = cb.as_ref().unchecked_ref::<js_sys::Function>().clone().into();
        reg(window, "preserveScrollDuringStructuralRender", v);
        cb.forget();
    }
    // syncPeqBandRowDomInPlace(stageIdx, bandIdx)
    {
        let w = window.clone();
        let cb = Closure::wrap(Box::new(move |s: f64, b: f64| {
            sync_row(&w, s as usize, b as usize);
            JsValue::UNDEFINED
        }) as Box<dyn FnMut(f64, f64) -> JsValue>);
        let v: JsValue = cb.as_ref().unchecked_ref::<js_sys::Function>().clone().into();
        reg(window, "syncPeqBandRowDomInPlace", v);
        cb.forget();
    }
    // updatePeqBand(stageIdx, bandIdx, field, val)
    {
        let w = window.clone();
        let cb = Closure::wrap(Box::new(move |s: f64, b: f64, field: JsValue, val: JsValue| {
            let field_str = field.as_string().unwrap_or_default();
            update_band(&w, s as usize, b as usize, &field_str, &val);
            JsValue::UNDEFINED
        }) as Box<dyn FnMut(f64, f64, JsValue, JsValue) -> JsValue>);
        let v: JsValue = cb.as_ref().unchecked_ref::<js_sys::Function>().clone().into();
        reg(window, "updatePeqBand", v);
        cb.forget();
    }
    // stepPeqGain(stageIdx, bandIdx, delta)
    {
        let w = window.clone();
        let cb = Closure::wrap(Box::new(move |s: f64, b: f64, d: f64| {
            step_gain(&w, s as usize, b as usize, d);
            JsValue::UNDEFINED
        }) as Box<dyn FnMut(f64, f64, f64) -> JsValue>);
        let v: JsValue = cb.as_ref().unchecked_ref::<js_sys::Function>().clone().into();
        reg(window, "stepPeqGain", v);
        cb.forget();
    }
    // resetPeqBand(stageIdx, bandIdx)
    {
        let w = window.clone();
        let cb = Closure::wrap(Box::new(move |s: f64, b: f64| {
            reset_band(&w, s as usize, b as usize);
            JsValue::UNDEFINED
        }) as Box<dyn FnMut(f64, f64) -> JsValue>);
        let v: JsValue = cb.as_ref().unchecked_ref::<js_sys::Function>().clone().into();
        reg(window, "resetPeqBand", v);
        cb.forget();
    }
    // changePeqChannel(stageIdx, newCh)
    {
        let w = window.clone();
        let cb = Closure::wrap(Box::new(move |s: f64, ch: JsValue| {
            change_channel(&w, s as usize, &ch.as_string().unwrap_or_default());
            JsValue::UNDEFINED
        }) as Box<dyn FnMut(f64, JsValue) -> JsValue>);
        let v: JsValue = cb.as_ref().unchecked_ref::<js_sys::Function>().clone().into();
        reg(window, "changePeqChannel", v);
        cb.forget();
    }
    // toggleSectionEnabled(sectionIdx, checked)
    {
        let w = window.clone();
        let cb = Closure::wrap(Box::new(move |s: f64, checked: JsValue| {
            toggle_section(&w, s as usize, js_truthy(&checked));
            JsValue::UNDEFINED
        }) as Box<dyn FnMut(f64, JsValue) -> JsValue>);
        let v: JsValue = cb.as_ref().unchecked_ref::<js_sys::Function>().clone().into();
        reg(window, "toggleSectionEnabled", v);
        cb.forget();
    }
    // renameSection(sectionIdx, newName)
    {
        let w = window.clone();
        let cb = Closure::wrap(Box::new(move |s: f64, name: JsValue| {
            rename_section(&w, s as usize, &name.as_string().unwrap_or_default());
            JsValue::UNDEFINED
        }) as Box<dyn FnMut(f64, JsValue) -> JsValue>);
        let v: JsValue = cb.as_ref().unchecked_ref::<js_sys::Function>().clone().into();
        reg(window, "renameSection", v);
        cb.forget();
    }
    // removePipelineStage(stageIdx)
    {
        let w = window.clone();
        let cb = Closure::wrap(Box::new(move |s: f64| {
            remove_stage(&w, s as usize);
            JsValue::UNDEFINED
        }) as Box<dyn FnMut(f64) -> JsValue>);
        let v: JsValue = cb.as_ref().unchecked_ref::<js_sys::Function>().clone().into();
        reg(window, "removePipelineStage", v);
        cb.forget();
    }
    // toggleApoEnabled(checked)
    {
        let w = window.clone();
        let cb = Closure::wrap(Box::new(move |checked: JsValue| {
            toggle_apo(&w, js_truthy(&checked));
            JsValue::UNDEFINED
        }) as Box<dyn FnMut(JsValue) -> JsValue>);
        let v: JsValue = cb.as_ref().unchecked_ref::<js_sys::Function>().clone().into();
        reg(window, "toggleApoEnabled", v);
        cb.forget();
    }
    // updateApoPreamp(val)
    {
        let w = window.clone();
        let cb = Closure::wrap(Box::new(move |v: f64| {
            update_apo_preamp(&w, v);
            JsValue::UNDEFINED
        }) as Box<dyn FnMut(f64) -> JsValue>);
        let v: JsValue = cb.as_ref().unchecked_ref::<js_sys::Function>().clone().into();
        reg(window, "updateApoPreamp", v);
        cb.forget();
    }
    // addApoFilterRow()
    {
        let w = window.clone();
        let cb = Closure::wrap(Box::new(move || {
            add_apo_filter(&w);
            JsValue::UNDEFINED
        }) as Box<dyn FnMut() -> JsValue>);
        let v: JsValue = cb.as_ref().unchecked_ref::<js_sys::Function>().clone().into();
        reg(window, "addApoFilterRow", v);
        cb.forget();
    }
    // updateApoFilter(idx, field, val)
    {
        let w = window.clone();
        let cb = Closure::wrap(Box::new(move |i: f64, field: JsValue, val: JsValue| {
            let field_str = field.as_string().unwrap_or_default();
            update_apo_filter(&w, i as usize, &field_str, &val);
            JsValue::UNDEFINED
        }) as Box<dyn FnMut(f64, JsValue, JsValue) -> JsValue>);
        let v: JsValue = cb.as_ref().unchecked_ref::<js_sys::Function>().clone().into();
        reg(window, "updateApoFilter", v);
        cb.forget();
    }
    // removeApoFilter(idx)
    {
        let w = window.clone();
        let cb = Closure::wrap(Box::new(move |i: f64| {
            remove_apo_filter(&w, i as usize);
            JsValue::UNDEFINED
        }) as Box<dyn FnMut(f64) -> JsValue>);
        let v: JsValue = cb.as_ref().unchecked_ref::<js_sys::Function>().clone().into();
        reg(window, "removeApoFilter", v);
        cb.forget();
    }
    // findMainCorrectionsRange()
    {
        let w = window.clone();
        let cb = Closure::wrap(Box::new(move || {
            let range = get_preset(&w)
                .and_then(|p| get_pipeline(&p))
                .and_then(|pipe| find_range(&pipe));
            range_obj(range)
        }) as Box<dyn FnMut() -> JsValue>);
        let v: JsValue = cb.as_ref().unchecked_ref::<js_sys::Function>().clone().into();
        reg(window, "findMainCorrectionsRange", v);
        cb.forget();
    }
    // allocateMainCorrectionsBand(initialFreq)
    {
        let w = window.clone();
        let cb = Closure::wrap(Box::new(move |f: f64| allocate_band(&w, f)) as Box<dyn FnMut(f64) -> JsValue>);
        let v: JsValue = cb.as_ref().unchecked_ref::<js_sys::Function>().clone().into();
        reg(window, "allocateMainCorrectionsBand", v);
        cb.forget();
    }
    // rollbackMainCorrectionsAllocation(stageIdx, bandIdx, snapshot)
    {
        let w = window.clone();
        let cb = Closure::wrap(Box::new(move |s: f64, b: f64, snap: JsValue| {
            rollback_allocation(&w, s as usize, b as usize, &snap);
            JsValue::UNDEFINED
        }) as Box<dyn FnMut(f64, f64, JsValue) -> JsValue>);
        let v: JsValue = cb.as_ref().unchecked_ref::<js_sys::Function>().clone().into();
        reg(window, "rollbackMainCorrectionsAllocation", v);
        cb.forget();
    }
    // getMainCorrectionsActiveHandles(pad, plotW, plotH)
    {
        let w = window.clone();
        let cb = Closure::wrap(Box::new(move |pad: JsValue, pw: f64, ph: f64| {
            active_handles(&w, &pad, pw, ph)
        }) as Box<dyn FnMut(JsValue, f64, f64) -> JsValue>);
        let v: JsValue = cb.as_ref().unchecked_ref::<js_sys::Function>().clone().into();
        reg(window, "getMainCorrectionsActiveHandles", v);
        cb.forget();
    }
    // evalSingleBandResponseGrid(stageIdx, bandIdx)
    {
        let w = window.clone();
        let cb = Closure::wrap(Box::new(move |s: f64, b: f64| {
            eval_single_band(&w, s as usize, b as usize)
        }) as Box<dyn FnMut(f64, f64) -> Result<JsValue, JsValue>>);
        let v: JsValue = cb.as_ref().unchecked_ref::<js_sys::Function>().clone().into();
        reg(window, "evalSingleBandResponseGrid", v);
        cb.forget();
    }
    true
}
