//! Live island: Rust orchestration for the cold live paths ported from
//! `js/live-routing.js` (R7 finale) — device-list refresh, latency
//! readout, 1 Hz details/labels tick, devicechange handling, battery
//! wiring. The recovery ladder, start/stop, and meter tap remain in JS:
//! the ladder is async platform choreography already gated by
//! `tests/live-regression.py`, and the 30 fps meter loop stays in JS
//! deliberately (reflective Rust calls per frame would cost more than
//! they save). State is reached via `window.__peqBridge` accessors;
//! leaf decisions already live in app-core (`live.rs`).

use std::cell::RefCell;
use std::collections::HashMap;

use wasm_bindgen::prelude::*;
use wasm_bindgen_futures::{future_to_promise, JsFuture};
use web_sys::{Element, HtmlElement, Window};

use crate::dom;

thread_local! {
    static DETAIL_CACHE: RefCell<HashMap<String, String>> = RefCell::new(HashMap::new());
    static LABEL_CACHE: RefCell<HashMap<String, String>> = RefCell::new(HashMap::new());
}

fn obj_get(o: &JsValue, key: &str) -> JsValue {
    dom::reflect_get(o, key)
}

fn obj_set(o: &JsValue, key: &str, val: &JsValue) {
    dom::reflect_set(o, key, val);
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
    v.as_f64().unwrap_or(f64::NAN)
}

fn js_round(x: f64) -> f64 {
    (x + 0.5).floor()
}

fn new_obj() -> JsValue {
    js_sys::Object::new().into()
}

fn js_str(v: &JsValue) -> String {
    v.as_string().unwrap_or_default()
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

fn call_window(window: &Window, name: &str, args: &[JsValue]) -> Option<JsValue> {
    dom::call_method(&dom::window_js(window), name, args)
}

async fn await_value(v: JsValue) -> Option<JsValue> {
    match v.dyn_into::<js_sys::Promise>() {
        Ok(p) => JsFuture::from(p).await.ok(),
        Err(v) => Some(v),
    }
}

fn live_state(window: &Window) -> Option<JsValue> {
    let v = call_bridge(window, "getLiveState", &[])?;
    if v.is_null() || v.is_undefined() { None } else { Some(v) }
}

fn audio_engine(window: &Window) -> JsValue {
    call_bridge(window, "getAudioEngine", &[]).unwrap_or(JsValue::NULL)
}

fn audio_el(window: &Window) -> JsValue {
    call_bridge(window, "getAudioEl", &[]).unwrap_or(JsValue::NULL)
}

fn el(doc: &web_sys::Document, id: &str) -> Option<Element> {
    dom::by_id(doc, id)
}

fn set_text(el: &Element, text: &str) {
    dom::set_text_in_place(el, text);
}

fn set_detail(window: &Window, id: &str, txt: &str) {
    let changed = DETAIL_CACHE.with(|c| {
        let mut c = c.borrow_mut();
        if c.get(id).map(|s| s.as_str()) == Some(txt) {
            false
        } else {
            c.insert(id.to_string(), txt.to_string());
            true
        }
    });
    if !changed {
        return;
    }
    if let Some(doc) = window.document() {
        if let Some(e) = el(&doc, id) {
            set_text(&e, txt);
        }
    }
}

fn set_label(window: &Window, id: &str, txt: &str) {
    if id.is_empty() {
        return;
    }
    let changed = LABEL_CACHE.with(|c| {
        let mut c = c.borrow_mut();
        if c.get(id).map(|s| s.as_str()) == Some(txt) {
            false
        } else {
            c.insert(id.to_string(), txt.to_string());
            true
        }
    });
    if !changed {
        return;
    }
    if let Some(doc) = window.document() {
        if let Some(e) = el(&doc, id) {
            set_text(&e, txt);
        }
    }
}

fn set_class(window: &Window, id: &str, cls: &str) {
    if id.is_empty() {
        return;
    }
    let changed = LABEL_CACHE.with(|c| {
        let mut c = c.borrow_mut();
        let key = format!("class:{id}");
        if c.get(&key).map(|s| s.as_str()) == Some(cls) {
            false
        } else {
            c.insert(key, cls.to_string());
            true
        }
    });
    if !changed {
        return;
    }
    if let Some(doc) = window.document() {
        if let Some(e) = el(&doc, id) {
            let ej = dom::js_value_of(&e);
            dom::reflect_set(&ej, "className", &JsValue::from_str(cls));
        }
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

fn num_str(v: f64) -> String {
    if v.fract() == 0.0 && v.abs() < 9.0e15 {
        format!("{}", v as i64)
    } else {
        format!("{v}")
    }
}

fn group_thousands(n: i64) -> String {
    let neg = n < 0;
    let mut digits = n.unsigned_abs().to_string();
    let mut out = String::new();
    while digits.len() > 3 {
        let split = digits.len() - 3;
        out = format!("{},{}", &digits[..split], &digits[split..]);
        digits = out.replace(',', "");
        if digits.len() <= 3 {
            break;
        }
        // Re-group from the plain digit string.
        let plain = digits.clone();
        let mut grouped = String::new();
        let bytes = plain.as_bytes();
        for (i, b) in bytes.iter().enumerate() {
            if i > 0 && (plain.len() - i) % 3 == 0 {
                grouped.push(',');
            }
            grouped.push(*b as char);
        }
        out = grouped;
        break;
    }
    if out.is_empty() {
        out = n.unsigned_abs().to_string();
    }
    if neg {
        format!("-{out}")
    } else {
        out
    }
}

// ---------------------------------------------------------------------------
// Latency readout (updateLiveLatencyReadout).
// ---------------------------------------------------------------------------

fn refresh_latency(window: &Window) {
    let Some(doc) = window.document() else { return };
    let ae = audio_engine(window);
    let ctx = obj_get(&ae, "ctx");
    let has_ctx = !ctx.is_null() && !ctx.is_undefined();
    if let Some(readout) = el(&doc, "liveLatencyReadout") {
        if !has_ctx {
            set_text(&readout, "Context not created yet");
        } else {
            let base_ms = js_num(&obj_get(&ctx, "baseLatency"));
            let base_ms = if base_ms.is_nan() { 0.0 } else { base_ms * 1000.0 };
            let out_lat = obj_get(&ctx, "outputLatency");
            let (out_s, total_s) = if out_lat.is_null() || out_lat.is_undefined() {
                ("n/a".to_string(), "n/a".to_string())
            } else {
                let o = js_num(&out_lat) * 1000.0;
                (js_to_fixed(o, 1), js_to_fixed(base_ms + o, 1))
            };
            let quantum = match obj_get(&ctx, "renderQuantumSize").as_f64() {
                Some(q) if obj_get(&ctx, "renderQuantumSize").as_f64().is_some() => {
                    format!(" · q{}", num_str(q))
                }
                _ => String::new(),
            };
            let sr = obj_get(&ctx, "sampleRate").as_f64().unwrap_or(0.0);
            set_text(
                &readout,
                &format!(
                    "ctx {} Hz{quantum} · base {} ms · out {out_s} ms · ≈{total_s} ms",
                    num_str(sr),
                    js_to_fixed(base_ms, 1)
                ),
            );
        }
    }
    if let Some(note) = el(&doc, "liveCtxReloadNote") {
        let applied = obj_get(&ae, "ctxPrefsApplied");
        let mismatch = has_ctx
            && !applied.is_null()
            && !applied.is_undefined()
            && el(&doc, "liveCtxSampleRateSelect").is_some()
            && el(&doc, "liveLatencyHintSelect").is_some()
            && {
                let sr_v = el(&doc, "liveCtxSampleRateSelect")
                    .map(|e| dom::str_prop(&dom::js_value_of(&e), "value"))
                    .unwrap_or_default();
                let lh_v = el(&doc, "liveLatencyHintSelect")
                    .map(|e| dom::str_prop(&dom::js_value_of(&e), "value"))
                    .unwrap_or_default();
                let sr_int: Option<i64> = sr_v.trim().parse::<i64>().ok();
                sr_int != obj_get(&applied, "sampleRate").as_f64().map(|x| x as i64)
                    || lh_v != js_str(&obj_get(&applied, "latencyHint"))
            };
        let _ = note.class_list().toggle_with_force("hidden", !mismatch);
        if mismatch {
            set_text(
                &note,
                "Sample-rate/latency changes apply on reload (the audio context is created once).",
            );
        }
    }
}

// ---------------------------------------------------------------------------
// Details + labels (1 Hz, Live tab only via tick gate).
// ---------------------------------------------------------------------------

fn refresh_details(window: &Window) {
    let ae = audio_engine(window);
    let ctx = obj_get(&ae, "ctx");
    let has_ctx = !ctx.is_null() && !ctx.is_undefined();
    if !has_ctx {
        set_detail(window, "liveDetailCtx", "not created");
    } else {
        let out_lat = obj_get(&ctx, "outputLatency");
        let base_ms = js_num(&obj_get(&ctx, "baseLatency"));
        let base_ms = if base_ms.is_nan() { 0.0 } else { base_ms * 1000.0 };
        let total_s = if out_lat.is_null() || out_lat.is_undefined() {
            "n/a".to_string()
        } else {
            js_to_fixed(base_ms + js_num(&out_lat) * 1000.0, 1)
        };
        let mut extra = String::new();
        let ps = obj_get(&ctx, "playbackStats");
        if !ps.is_null() && !ps.is_undefined() {
            let frames = obj_get(&ps, "totalFramesCount");
            if !frames.is_null() && !frames.is_undefined() {
                if let Some(n) = frames.as_f64() {
                    extra = format!(" · {} fr", group_thousands(n as i64));
                }
            }
        }
        let sr = obj_get(&ctx, "sampleRate").as_f64().unwrap_or(0.0);
        set_detail(
            window,
            "liveDetailCtx",
            &format!(
                "{} · {} kHz · ≈{} ms{}",
                js_str(&obj_get(&ctx, "state")),
                js_to_fixed(sr / 1000.0, 1),
                total_s,
                extra
            ),
        );
    }
    // Input track settings.
    let live = live_state(window);
    let track = live.as_ref().and_then(|ls| {
        let stream = obj_get(ls, "stream");
        if stream.is_null() || stream.is_undefined() {
            return None;
        }
        let tracks = dom::call_method(&stream, "getAudioTracks", &[])?;
        let first = dom::reflect_get(&tracks, "0");
        if first.is_null() || first.is_undefined() { None } else { Some(first) }
    });
    match &track {
        Some(track) => {
            let label = {
                let l = js_str(&obj_get(track, "label"));
                if l.is_empty() { "input".to_string() } else { l }
            };
            match dom::call_method(track, "getSettings", &[]) {
                Some(s) => {
                    let rate = obj_get(&s, "sampleRate");
                    let rate_s = if js_truthy(&rate) { num_str(js_num(&rate)) } else { "?".to_string() };
                    let ch = obj_get(&s, "channelCount");
                    let ch_s = if js_truthy(&ch) { num_str(js_num(&ch)) } else { "?".to_string() };
                    let aec = if js_truthy(&obj_get(&s, "echoCancellation")) { "on" } else { "off" };
                    set_detail(
                        window,
                        "liveDetailInput",
                        &format!("{label} · {rate_s} Hz · {ch_s}ch · AEC {aec}"),
                    );
                }
                None => set_detail(window, "liveDetailInput", &label),
            }
        }
        None => set_detail(window, "liveDetailInput", "stopped"),
    }
    // Output sink.
    if has_ctx && !obj_get(&ctx, "sinkId").is_undefined() {
        let sink_id = js_str(&obj_get(&ctx, "sinkId"));
        let lbl = if !sink_id.is_empty() {
            let doc = window.document();
            let sel = doc.as_ref().and_then(|d| el(d, "liveOutputSelect"));
            let from_sel = sel.and_then(|s| {
                let sj = dom::js_value_of(&s);
                let opts = dom::reflect_get(&sj, "selectedOptions");
                let first = dom::reflect_get(&opts, "0");
                if first.is_null() || first.is_undefined() {
                    return None;
                }
                let ds = dom::reflect_get(&first, "dataset");
                let dl = js_str(&dom::reflect_get(&ds, "deviceLabel"));
                if !dl.is_empty() {
                    Some(dl)
                } else {
                    let tc = js_str(&dom::reflect_get(&first, "textContent"));
                    if tc.is_empty() { None } else { Some(tc) }
                }
            });
            from_sel.unwrap_or(sink_id)
        } else {
            "system default".to_string()
        };
        let sliced: String = lbl.chars().take(44).collect();
        set_detail(window, "liveDetailOutput", &sliced);
    } else {
        set_detail(window, "liveDetailOutput", "system default");
    }
    // DSP engine (compose optional Virtual Surround suffix before writing so the cache never thrashes).
    let ei = obj_get(&ae, "engineInfo");
    let mut engine_text = if ei.is_null() || ei.is_undefined() {
        "—".to_string()
    } else if js_str(&obj_get(&ei, "kind")) == "worklet" {
        let ctx_extra = if has_ctx {
            let b = js_num(&obj_get(&ctx, "baseLatency"));
            let b = if b.is_nan() { 0.0 } else { b };
            let o = obj_get(&ctx, "outputLatency");
            let o = if o.is_null() || o.is_undefined() { 0.0 } else { js_num(&o) };
            (b + o) * 1000.0
        } else {
            0.0
        };
        let lat_ms = js_num(&obj_get(&ei, "latencyMs"));
        let lat_ms = if lat_ms.is_nan() { 0.0 } else { lat_ms };
        let tot = lat_ms + ctx_extra;
        let lat_s = if js_truthy(&obj_get(&ei, "latencyMs")) {
            format!("{} ms", js_to_fixed(lat_ms, 1))
        } else {
            "0 ms".to_string()
        };
        let ir = obj_get(&ei, "irFrames");
        let ir_s = if js_truthy(&ir) {
            format!(" · IR {}", num_str(js_num(&ir)))
        } else {
            String::new()
        };
        format!(
            "briq WASM {} ({}) · {} eff · lat {} · tot ~{} ms{}",
            js_str(&obj_get(&ei, "version")),
            js_str(&obj_get(&ei, "variant")),
            num_str(js_num(&obj_get(&ei, "effects"))),
            lat_s,
            js_to_fixed(tot, 1),
            ir_s
        )
    } else {
        let reason = obj_get(&ei, "reason");
        if js_truthy(&reason) {
            format!("WebAudio fallback — {}", js_str(&reason))
        } else {
            "WebAudio fallback".to_string()
        }
    };
    let upmix = call_bridge(window, "getStateValue", &[JsValue::from_str("upmix71")]).unwrap_or(JsValue::NULL);
    if !upmix.is_null() && js_truthy(&obj_get(&upmix, "enabled")) {
        let ub = call_window(window, "upmix71StageBackend", &[])
            .and_then(|v| v.as_string())
            .filter(|s| !s.is_empty());
        match &ub {
            Some(u) => engine_text.push_str(&format!(" · Virtual Surround exp ({u})")),
            None => engine_text.push_str(" · Virtual Surround exp"),
        }
    }
    set_detail(window, "liveDetailEngine", &engine_text);
    // Graph stats.
    let branch = obj_get(&ae, "activeBranch");
    if branch.is_null() || branch.is_undefined() {
        set_detail(window, "liveDetailGraph", "—");
    } else {
        let nodes_len = obj_get(&branch, "nodes");
        let nodes_n = obj_get(&nodes_len, "length").as_f64().unwrap_or(0.0) as i64;
        let patch = obj_get(&ae, "activePatch");
        let patch_keys = if patch.is_null() || patch.is_undefined() {
            0
        } else if let Ok(obj) = patch.clone().dyn_into::<js_sys::Object>() {
            let keys = js_sys::Object::keys(&obj);
            let mut count = 0usize;
            for i in 0..keys.length() {
                let k = keys.get(i);
                if js_truthy(&dom::reflect_get(&patch, &k.as_string().unwrap_or_default())) {
                    count += 1;
                }
            }
            count
        } else {
            0
        };
        let seq = obj_get(&ae, "rebuildSeq").as_f64().unwrap_or(0.0) as i64;
        set_detail(
            window,
            "liveDetailGraph",
            &format!("{nodes_n} nodes · rebuild #{seq} · {patch_keys} patch pts"),
        );
    }
    // Heap.
    {
        let perf = dom::reflect_get(&dom::window_js(window), "performance");
        let mem = dom::reflect_get(&perf, "memory");
        if mem.is_undefined() || mem.is_null() {
            set_detail(window, "liveDetailHeap", "n/a (browser)");
        } else {
            let used = js_num(&obj_get(&mem, "usedJSHeapSize")) / 1048576.0;
            let lim = js_num(&obj_get(&mem, "jsHeapSizeLimit")) / 1048576.0;
            set_detail(
                window,
                "liveDetailHeap",
                &format!("{} / {} MB", js_to_fixed(used, 0), js_to_fixed(lim, 0)),
            );
        }
    }
    // Battery.
    let bat = live.as_ref().map(|ls| obj_get(ls, "battery")).unwrap_or(JsValue::NULL);
    if bat.is_null() || bat.is_undefined() {
        set_detail(window, "liveDetailBattery", "n/a");
    } else {
        let pct = js_round(js_num(&obj_get(&bat, "level")) * 100.0) as i64;
        let suffix = if js_truthy(&obj_get(&bat, "charging")) { " · charging" } else { " · discharging" };
        set_detail(window, "liveDetailBattery", &format!("{pct}%{suffix}"));
    }
    // Meter fps measured.
    let now = perf_now(window);
    if let Some(ls) = &live {
        let last_ts = obj_get(ls, "lastFpsTs").as_f64().unwrap_or(0.0);
        let frames = obj_get(ls, "meterFrames").as_f64().unwrap_or(0.0);
        if last_ts != 0.0 {
            let dt = (now - last_ts) / 1000.0;
            if dt >= 0.9 {
                let last_frames = obj_get(ls, "lastFpsFrames").as_f64().unwrap_or(0.0);
                let measured = ((frames - last_frames) / dt + 0.5).floor() as i64;
                obj_set(ls, "meterFpsMeasured", &JsValue::from_f64(measured as f64));
                obj_set(ls, "lastFpsTs", &JsValue::from_f64(now));
                obj_set(ls, "lastFpsFrames", &JsValue::from_f64(frames));
            }
        } else {
            obj_set(ls, "lastFpsTs", &JsValue::from_f64(now));
            obj_set(ls, "lastFpsFrames", &JsValue::from_f64(frames));
        }
        let target = call_window(window, "effectiveLiveMeterFps", &[])
            .and_then(|v| v.as_f64())
            .unwrap_or(30.0) as i64;
        let text = if js_truthy(&obj_get(ls, "active")) {
            let measured = obj_get(ls, "meterFpsMeasured").as_f64().unwrap_or(0.0) as i64;
            format!("{measured} fps (target {target})")
        } else {
            format!("target {target} fps")
        };
        set_detail(window, "liveDetailFps", &text);
    }
    let _ = call_window(window, "maybeAutoSuspendContext", &[]);
}

fn perf_now(window: &Window) -> f64 {
    let perf = dom::reflect_get(&dom::window_js(window), "performance");
    dom::call_method(&perf, "now", &[])
        .and_then(|v| v.as_f64())
        .unwrap_or(0.0)
}

thread_local! {
    static LAST_LABELS: RefCell<Option<(bool, u64, bool, bool)>> = const { RefCell::new(None) };
}

fn refresh_labels(window: &Window) {
    let ae = audio_engine(window);
    let ls = live_state(window);
    let (muted, gain_db) = match &ls {
        Some(l) => (
            js_truthy(&obj_get(l, "muted")),
            obj_get(l, "outputGainDb").as_f64().unwrap_or(0.0),
        ),
        None => (false, 0.0),
    };
    let dsp = js_truthy(&obj_get(&ae, "dspActive"));
    let lim = js_truthy(&obj_get(&ae, "limiterEnabled"));
    let key = (muted, gain_db.to_bits(), dsp, lim);
    let same = LAST_LABELS.with(|c| {
        let mut c = c.borrow_mut();
        if *c == Some(key) {
            true
        } else {
            *c = Some(key);
            false
        }
    });
    if same {
        return;
    }
    set_label(
        window,
        "liveOutVolLabel",
        &if muted {
            "MUTE".to_string()
        } else {
            format!("{}{} dB", if gain_db >= 0.0 { "+" } else { "" }, js_to_fixed(gain_db, 1))
        },
    );
    if let Some(doc) = window.document() {
        if let Some(slider) = el(&doc, "liveOutVolSlider") {
            let active = doc.active_element().map(|e| dom::js_value_of(&e));
            let is_active = active
                .as_ref()
                .map(|a| a == &dom::js_value_of(&slider))
                .unwrap_or(false);
            if !is_active {
                let want = num_str(gain_db);
                if value_str(&slider) != want {
                    set_value(&slider, &want);
                }
            }
        }
    }
    set_label(window, "liveMuteBtn", if muted { "Unmute" } else { "Mute" });
    set_class(
        window,
        "liveMuteBtn",
        if muted {
            "lg-btn px-2.5 py-1 text-xs font-semibold lg-btn-rose"
        } else {
            "lg-btn px-2.5 py-1 text-xs font-semibold"
        },
    );
    set_label(
        window,
        "liveDspToggleLabel",
        if dsp { "DSP on" } else { "DSP bypassed" },
    );
    set_class(
        window,
        "liveDspToggleDot",
        &format!(
            "w-2 h-2 rounded-full {}",
            if dsp {
                "bg-emerald-300 shadow-[0_0_8px_rgba(110,231,183,0.9)]"
            } else {
                "bg-amber-300"
            }
        ),
    );
    set_class(
        window,
        "liveDspToggleBtn",
        &format!(
            "lg-btn px-3 py-1.5 text-xs font-semibold flex items-center gap-1.5 {}",
            if dsp { "lg-btn-emerald" } else { "lg-btn-amber" }
        ),
    );
    set_label(window, "liveLimiterBtn", if lim { "Limiter on" } else { "Limiter off" });
    let lim_cls = if lim {
        "lg-btn lg-btn-emerald px-3 py-1.5 text-xs font-mono"
    } else {
        "lg-btn px-3 py-1.5 text-xs font-mono text-slate-300"
    };
    set_class(window, "liveLimiterBtn", lim_cls);
}

// ---------------------------------------------------------------------------
// Device lists (refreshLiveDeviceLists).
// ---------------------------------------------------------------------------

fn value_str(el: &Element) -> String {
    dom::str_prop(&dom::js_value_of(el), "value")
}

fn set_value(el: &Element, v: &str) {
    dom::reflect_set(&dom::js_value_of(el), "value", &JsValue::from_str(v));
}

fn selected_dataset_label(el: &Element) -> String {
    let ej = dom::js_value_of(el);
    let opts = dom::reflect_get(&ej, "selectedOptions");
    let first = dom::reflect_get(&opts, "0");
    if first.is_null() || first.is_undefined() {
        return String::new();
    }
    let ds = dom::reflect_get(&first, "dataset");
    js_str(&dom::reflect_get(&ds, "deviceLabel"))
}

fn make_option(window: &Window, value: &str, label: &str, text: &str, group: &str) -> Option<Element> {
    let doc = window.document()?;
    let opt = doc.create_element("option").ok()?;
    let oj = dom::js_value_of(&opt);
    dom::reflect_set(&oj, "value", &JsValue::from_str(value));
    let dataset = dom::reflect_get(&oj, "dataset");
    dom::reflect_set(&dataset, "deviceLabel", &JsValue::from_str(label));
    dom::reflect_set(&dataset, "groupId", &JsValue::from_str(group));
    opt.set_text_content(Some(text));
    Some(opt)
}

async fn refresh_device_lists(window: &Window) {
    let Some(doc) = window.document() else { return };
    let Some(input_sel) = el(&doc, "liveInputSelect") else { return };
    let output_sel = el(&doc, "liveOutputSelect");
    let nav = dom::reflect_get(&dom::window_js(window), "navigator");
    let md = dom::reflect_get(&nav, "mediaDevices");
    if !dom::reflect_get(&md, "enumerateDevices").is_function() {
        return;
    }
    let Some(v) = dom::call_method(&md, "enumerateDevices", &[]) else { return };
    let Some(devices_v) = await_value(v).await else { return };
    if !js_sys::Array::is_array(&devices_v) {
        return;
    }
    let devices = js_sys::Array::from(&devices_v);
    let n_dev = devices.length() as usize;
    if let Some(ls) = live_state(window) {
        obj_set(&ls, "devicesKnown", &JsValue::from_bool(n_dev > 0));
    }
    let dev_at = |i: u32| devices.get(i);
    let dev_str = |i: u32, k: &str| -> String { js_str(&obj_get(&dev_at(i), k)) };
    let filtered = |kind: &str| -> Vec<u32> {
        (0..n_dev as u32)
            .filter(|&i| dev_str(i, "kind") == kind)
            .collect()
    };

    // fill(inputSel, "audioinput", "Audio input")
    {
        let prev = value_str(&input_sel);
        let prev_label = selected_dataset_label(&input_sel);
        let list = filtered("audioinput");
        dom::reflect_set(&dom::js_value_of(&input_sel), "innerHTML", &JsValue::from_str(""));
        for (k, &di) in list.iter().enumerate() {
            let label = dev_str(di, "label");
            let text = if label.is_empty() {
                format!("Audio input {}", k + 1)
            } else {
                label.clone()
            };
            if let Some(opt) = make_option(
                window,
                &dev_str(di, "deviceId"),
                &label,
                &text,
                &dev_str(di, "groupId"),
            ) {
                if let Ok(node) = opt.dyn_into::<web_sys::Node>() {
                    let _ = input_sel.append_child(&node);
                }
            }
        }
        let saved_in = call_window(window, "getSavedInputIdentity", &[]);
        let saved_match = saved_in.as_ref().and_then(|s| {
            if s.is_null() || s.is_undefined() {
                return None;
            }
            call_window(
                window,
                "matchLiveDevice",
                &[devices_v.clone(), JsValue::from_str("audioinput"), s.clone()],
            )
            .filter(|m| !m.is_null() && !m.is_undefined())
        });
        let mut wanted = String::new();
        if let Some(m) = &saved_match {
            let id = js_str(&obj_get(m, "deviceId"));
            if !id.is_empty() {
                wanted = id;
            }
        }
        if wanted.is_empty() && !prev.is_empty() && list.iter().any(|&di| dev_str(di, "deviceId") == prev) {
            wanted = prev.clone();
        }
        if wanted.is_empty() && !prev_label.is_empty() {
            if let Some(&di) = list.iter().find(|&&di| dev_str(di, "label") == prev_label) {
                wanted = dev_str(di, "deviceId");
            }
        }
        if wanted.is_empty() {
            if let Some(&di) = list
                .iter()
                .find(|&&di| dev_str(di, "label").to_lowercase().contains("blackhole"))
            {
                wanted = dev_str(di, "deviceId");
            }
        }
        if wanted.is_empty() {
            if let Some(&di) = list.first() {
                wanted = dev_str(di, "deviceId");
            }
        }
        if !wanted.is_empty() {
            set_value(&input_sel, &wanted);
        }
        dom::reflect_set(&dom::js_value_of(&input_sel), "disabled", &JsValue::from_bool(list.is_empty()));
    }

    let sink_supported = {
        let ctor = dom::reflect_get(&dom::window_js(window), "AudioContext");
        let proto = dom::reflect_get(&ctor, "prototype");
        js_sys::Reflect::has(&proto, &JsValue::from_str("setSinkId")).unwrap_or(false)
    };

    if let Some(output_sel) = &output_sel {
        dom::reflect_set(&dom::js_value_of(output_sel), "innerHTML", &JsValue::from_str(""));
        if let Some(def) = make_option(window, "", "", "System default output", "") {
            if let Ok(node) = def.dyn_into::<web_sys::Node>() {
                let _ = output_sel.append_child(&node);
            }
        }
        let outs = filtered("audiooutput");
        for (k, &di) in outs.iter().enumerate() {
            let did = dev_str(di, "deviceId");
            if did == "default" {
                continue;
            }
            let label = dev_str(di, "label");
            let text = if label.is_empty() {
                format!("Audio output {}", k + 1)
            } else {
                label.clone()
            };
            if let Some(opt) = make_option(window, &did, &label, &text, &dev_str(di, "groupId")) {
                if let Ok(node) = opt.dyn_into::<web_sys::Node>() {
                    let _ = output_sel.append_child(&node);
                }
            }
        }
        dom::reflect_set(&dom::js_value_of(output_sel), "disabled", &JsValue::from_bool(!sink_supported));
        let saved_out = call_window(window, "getSavedOutputIdentity", &[]);
        let match_out = saved_out.as_ref().and_then(|s| {
            if s.is_null() || s.is_undefined() {
                return None;
            }
            call_window(
                window,
                "matchLiveDevice",
                &[devices_v.clone(), JsValue::from_str("audiooutput"), s.clone()],
            )
            .filter(|m| !m.is_null() && !m.is_undefined())
        });
        let ls = live_state(window);
        if saved_out.as_ref().map(|s| !s.is_null() && !s.is_undefined()).unwrap_or(false)
            && match_out.is_none()
        {
            if let Some(ls) = &ls {
                obj_set(ls, "sinkNeedsRebind", &JsValue::from_bool(true));
            }
        }
        let present_now = match_out.is_some();
        if present_now {
            let prev = ls
                .as_ref()
                .map(|l| js_truthy(&obj_get(l, "outputPresentPrev")))
                .unwrap_or(true);
            if !prev {
                if let Some(ls) = &ls {
                    obj_set(ls, "outputAppearedTs", &JsValue::from_f64(js_sys::Date::now()));
                }
                let did = match_out
                    .as_ref()
                    .map(|m| js_str(&obj_get(m, "deviceId")))
                    .unwrap_or_default();
                let payload = new_obj();
                obj_set(&payload, "deviceId", &JsValue::from_str(&did));
                let _ = call_window(
                    window,
                    "wedgeLog",
                    &[JsValue::from_str("output-appeared"), payload],
                );
            }
        }
        if let Some(ls) = &ls {
            obj_set(ls, "outputPresentPrev", &JsValue::from_bool(present_now));
        }
        if let Some(m) = &match_out {
            let did = js_str(&obj_get(m, "deviceId"));
            if did != "default" {
                set_value(output_sel, &did);
                let ae = audio_engine(window);
                let ctx_now = obj_get(&ae, "ctx");
                if !ctx_now.is_null() && !ctx_now.is_undefined() {
                    let has_sink = js_sys::Reflect::has(&ctx_now, &JsValue::from_str("setSinkId"))
                        .unwrap_or(false);
                    let cur_sink = js_str(&obj_get(&ctx_now, "sinkId"));
                    let needs = ls
                        .as_ref()
                        .map(|l| js_truthy(&obj_get(l, "sinkNeedsRebind")))
                        .unwrap_or(false);
                    if has_sink && (cur_sink != did || needs) {
                        let _ = call_window(
                            window,
                            "requestAudioRecovery",
                            &[JsValue::from_str("device-list")],
                        );
                    }
                }
            }
        }
        if let Some(note) = el(&doc, "liveOutputNote") {
            set_text(
                &note,
                if sink_supported {
                    "Output device (Chromium)"
                } else {
                    "Output selection needs Chromium — using system default"
                },
            );
        }
    }

    let _ = call_window(window, "ensureCtxWatchdog", &[]);

    if let Some(ls) = live_state(window) {
        let active = js_truthy(&obj_get(&ls, "active"));
        let active_id = js_str(&obj_get(&ls, "activeDeviceId"));
        if active && !active_id.is_empty() {
            let still = (0..n_dev as u32).any(|i| {
                dev_str(i, "kind") == "audioinput" && dev_str(i, "deviceId") == active_id
            });
            if !still {
                let opts = new_obj();
                obj_set(&opts, "keepIntent", &JsValue::from_bool(true));
                let _ = call_window(window, "stopLiveInput", &[opts]);
                let label = call_window(window, "waitingForLabel", &[])
                    .and_then(|v| v.as_string())
                    .unwrap_or_else(|| "input device".to_string());
                let _ = call_window(
                    window,
                    "setLiveRoutingStatus",
                    &[JsValue::from_str(&format!("Waiting for {label}…")), JsValue::from_bool(false)],
                );
                let _ = call_window(window, "scheduleLiveRestart", &[]);
            }
        }
    }
}

// ---------------------------------------------------------------------------
// 1 Hz tick (auto-suspend and clock reading stay JS; details/labels here).
// ---------------------------------------------------------------------------

thread_local! {
    static TICK_TIMER: std::cell::Cell<Option<i32>> = const { std::cell::Cell::new(None) };
    static TICK_CB: std::cell::RefCell<Option<Closure<dyn FnMut()>>> = const { std::cell::RefCell::new(None) };
    static TICK_WIN: std::cell::RefCell<Option<Window>> = const { std::cell::RefCell::new(None) };
}

/// Pause the 1 Hz background timer while hidden and the engine meter tick is already
/// running (at 500 ms) and sampling the wedge detector; always run otherwise.
pub fn sync_timer() {
    let want = !(crate::app::quick::hidden() && crate::app::engine::is_ticking());
    let Some(window) = TICK_WIN.with_borrow(Clone::clone) else { return };
    if want {
        if TICK_TIMER.get().is_some() {
            return;
        }
        let func: Option<JsValue> = TICK_CB.with_borrow(|slot| {
            slot.as_ref().map(|cb| cb.as_ref().unchecked_ref::<js_sys::Function>().clone().into())
        });
        if let Some(func) = func {
            let handle = dom::call_method(
                &dom::window_js(&window),
                "setInterval",
                &[func, JsValue::from(1000u32)],
            )
            .and_then(|v| v.as_f64())
            .map(|v| v as i32);
            TICK_TIMER.set(handle);
        }
    } else if let Some(handle) = TICK_TIMER.take() {
        window.clear_interval_with_handle(handle);
    }
}

fn tick(window: &Window) {
    thread_local! {
        static EVEN_TICK: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    }
    let hidden = crate::app::quick::hidden();
    if !hidden {
        crate::app::undo::poll_tick();
        let even = EVEN_TICK.with(|c| {
            let next = !c.get();
            c.set(next);
            next
        });
        if even {
            crate::app::surround::tick_2s();
        }
    }
    let active = crate::app::quick::live(|l| l.active()).unwrap_or(false);
    let playing_file = crate::app::quick::file_playing();
    let playing_spatial = crate::app::quick::spatial_playing();
    if hidden && !active && !playing_file && !playing_spatial {
        return;
    }
    let has_ctx = crate::app::quick::engine(|e| e.ctx().is_some()).unwrap_or(false);
    if has_ctx {
        crate::app::live::detect_wedge(crate::js::now());
        crate::app::live::suspend_if_idle();
    }
    if !hidden && crate::layout::tab_is("live") {
        refresh_details(window);
        refresh_labels(window);
    }
}

fn reg(window: &Window, name: &str, f: JsValue) {
    dom::reflect_set(&dom::window_js(window), name, &f);
}

pub fn init(window: &Window) -> bool {
    let b = bridge(window);
    if b.is_null() || b.is_undefined() {
        return false;
    }
    if live_state(window).is_none() {
        return false;
    }
    // window.refreshLiveDeviceLists (async -> Promise)
    {
        let w = window.clone();
        let cb = Closure::wrap(Box::new(move || {
            let w2 = w.clone();
            future_to_promise(async move {
                refresh_device_lists(&w2).await;
                Ok(JsValue::UNDEFINED)
            })
        }) as Box<dyn FnMut() -> js_sys::Promise>);
        let v: JsValue = cb.as_ref().unchecked_ref::<js_sys::Function>().clone().into();
        reg(window, "refreshLiveDeviceLists", v);
        cb.forget();
    }
    // window.updateLiveLatencyReadout / refreshLiveDetails / refreshLiveControlLabels
    for name in ["updateLiveLatencyReadout", "refreshLiveDetails", "refreshLiveControlLabels"] {
        let w = window.clone();
        let which = name.to_string();
        let cb = Closure::wrap(Box::new(move || {
            match which.as_str() {
                "updateLiveLatencyReadout" => refresh_latency(&w),
                "refreshLiveDetails" => refresh_details(&w),
                _ => refresh_labels(&w),
            }
            JsValue::UNDEFINED
        }) as Box<dyn FnMut() -> JsValue>);
        let v: JsValue = cb.as_ref().unchecked_ref::<js_sys::Function>().clone().into();
        reg(window, name, v);
        cb.forget();
    }
    // 1 s tick (managed by `sync_timer()` so hidden active audio runs one timer only).
    {
        let w = window.clone();
        let cb = Closure::wrap(Box::new(move || {
            tick(&w);
        }) as Box<dyn FnMut()>);
        TICK_CB.set(Some(cb));
        TICK_WIN.set(Some(window.clone()));
        sync_timer();
    }
    // devicechange -> rebind flag + refresh + immediate restart when waiting.
    {
        let nav = dom::reflect_get(&dom::window_js(window), "navigator");
        let md = dom::reflect_get(&nav, "mediaDevices");
        if md.is_object() {
            let w = window.clone();
            dom::on_event(&md, "devicechange", move |_ev| {
                let w2 = w.clone();
                wasm_bindgen_futures::spawn_local(async move {
                    let paused = {
                        let ael = audio_el(&w2);
                        obj_get(&ael, "paused").as_bool().unwrap_or(true)
                    };
                    let ls = live_state(&w2);
                    if let Some(ls) = &ls {
                        obj_set(ls, "devicesChangedTs", &js_sys::Date::now().into());
                    }
                    let want = ls
                        .as_ref()
                        .map(|l| js_truthy(&obj_get(l, "wantActive")))
                        .unwrap_or(false);
                    if want || !paused {
                        if let Some(ls) = &ls {
                            obj_set(ls, "sinkNeedsRebind", &JsValue::from_bool(true));
                        }
                    }
                    refresh_device_lists(&w2).await;
                    let ls2 = live_state(&w2);
                    let (want2, active2, busy2) = match &ls2 {
                        Some(l) => (
                            js_truthy(&obj_get(l, "wantActive")),
                            js_truthy(&obj_get(l, "active")),
                            js_truthy(&obj_get(l, "busy")),
                        ),
                        None => (false, false, false),
                    };
                    if want2 && !active2 && !busy2 {
                        let _ = call_window(&w2, "startLiveInput", &[]);
                    }
                });
            });
        }
    }
    // Battery wiring (charging/level -> meter fps + details).
    {
        let nav = dom::reflect_get(&dom::window_js(window), "navigator");
        if dom::reflect_get(&nav, "getBattery").is_function() {
            let w = window.clone();
            wasm_bindgen_futures::spawn_local(async move {
                let nav = dom::reflect_get(&dom::window_js(&w), "navigator");
                let Some(v) = dom::call_method(&nav, "getBattery", &[]) else {
                    return;
                };
                let Some(battery) = await_value(v).await else { return };
                if let Some(ls) = live_state(&w) {
                    obj_set(&ls, "battery", &battery);
                }
                let bw = w.clone();
                let bb = battery.clone();
                dom::on_simple(&bb, "chargingchange", move || {
                    let _ = call_window(&bw, "applyLiveMeterFps", &[]);
                    refresh_details(&bw);
                });
                let bw2 = w.clone();
                dom::on_simple(&bb, "levelchange", move || {
                    let _ = call_window(&bw2, "applyLiveMeterFps", &[]);
                    refresh_details(&bw2);
                });
            });
        }
    }
    // Initial population (JS parse-time calls are typeof-guarded).
    refresh_latency(window);
    dom::reflect_set(&dom::window_js(window), "__liveLatencyDirty", &JsValue::from_bool(false));
    {
        let w = window.clone();
        wasm_bindgen_futures::spawn_local(async move {
            refresh_device_lists(&w).await;
        });
    }
    true
}
