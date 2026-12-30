//! PEQ island: served-app takeover of `#effeTuneWorkbenchContainer`.
//! Mirrors `js/peq-workbench.js` `renderPeqWorkbench` grouping/markup
//! (section headers, block headers, band rows with identical IDs and
//! classes). State authority stays JS-side: the island reads the
//! preset through `window.__peqBridge.getPresetJson()` and applies
//! every edit through the existing `window.updatePeqBand` /
//! `stepPeqGain` / `resetPeqBand` / channel/section handlers, which
//! mutate `state.preset`, recalculate, and sync row DOM in place by
//! ID. Island signals change only on structural refresh (preset
//! load/undo/channel/remove — exactly where JS re-renders wholesale),
//! so typing focus is never disturbed. `renderPeqWorkbench` delegates
//! to `window.__peqIslandRefresh` (registered here) for the EffeTune
//! container; the APO section remains JS-rendered inside that call.

use std::cell::RefCell;
use std::collections::{BTreeMap, HashSet};

use leptos::html::Div;
use leptos::prelude::*;
use serde_json::Value;
use wasm_bindgen::prelude::*;
use web_sys::{Element, HtmlElement, IntersectionObserver, IntersectionObserverEntry, IntersectionObserverInit, Window};

use crate::dom;
use crate::peq::{fmt_freq, is_no_gain, Band, FILTER_TYPES};

#[derive(Clone, Debug)]
struct StageView {
    idx: usize,
    enabled: bool,
    channel: String,
    bands: Vec<Band>,
}

#[derive(Clone, Debug)]
struct Group {
    section_idx: Option<usize>,
    title: String,
    enabled: bool,
    blocks: Vec<StageView>,
}

fn truthy(v: Option<&Value>) -> bool {
    match v {
        Some(Value::Bool(b)) => *b,
        Some(Value::Number(n)) => n.as_f64().map(|x| x != 0.0 && x.is_finite()).unwrap_or(false),
        Some(Value::String(s)) => !s.is_empty(),
        Some(_) => true,
        None => false,
    }
}

fn num(v: Option<&Value>) -> f64 {
    match v {
        Some(Value::Number(n)) => n.as_f64().unwrap_or(f64::NAN),
        Some(Value::String(s)) => s.trim().parse::<f64>().unwrap_or(f64::NAN),
        _ => f64::NAN,
    }
}

fn band_of(p: &Value, b: usize) -> Band {
    let get = |k: &str| p.get(format!("{k}{b}"));
    let enabled = truthy(get("e"));
    let t = get("t")
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty())
        .unwrap_or("pk")
        .to_lowercase();
    let f_raw = get("f");
    let f = if matches!(f_raw, Some(Value::Number(_))) {
        num(f_raw)
    } else {
        crate::peq::DEFAULT_15_BAND_FREQS[b]
    };
    let g_raw = get("g");
    let g = if matches!(g_raw, Some(Value::Number(_))) { num(g_raw) } else { 0.0 };
    let q_raw = get("q");
    let q = if matches!(q_raw, Some(Value::Number(_))) { num(q_raw) } else { 1.0 };
    Band { enabled, t, f, g, q }
}

/// Grouping mirror of renderPeqWorkbench (js/peq-workbench.js:47-68).
fn parse_groups(preset: Option<&Value>) -> (bool, Vec<Group>) {
    let Some(pipe) = preset.and_then(|p| p.get("pipeline")).and_then(|p| p.as_array()) else {
        return (false, Vec::new());
    };
    let mut groups: Vec<Group> = Vec::new();
    let mut current = Group {
        section_idx: None,
        title: "Default Pipeline Section".to_string(),
        enabled: true,
        blocks: Vec::new(),
    };
    for (idx, stage) in pipe.iter().enumerate() {
        let name = stage.get("name").and_then(|v| v.as_str()).unwrap_or("");
        if name == "Section" {
            if current.section_idx.is_some() || !current.blocks.is_empty() {
                groups.push(std::mem::replace(
                    &mut current,
                    Group {
                        section_idx: None,
                        title: "Default Pipeline Section".to_string(),
                        enabled: true,
                        blocks: Vec::new(),
                    },
                ));
            }
            current.section_idx = Some(idx);
            let cm = stage
                .get("parameters")
                .and_then(|p| p.get("cm"))
                .and_then(|v| v.as_str())
                .filter(|s| !s.is_empty())
                .unwrap_or("Untitled Section");
            current.title = cm.to_string();
            current.enabled = !matches!(stage.get("enabled"), Some(Value::Bool(false)));
            current.blocks = Vec::new();
        } else if name == "15Band PEQ" || name == "PEQ" {
            let ch_raw = stage.get("channel").and_then(|v| v.as_str()).unwrap_or("");
            let channel = if ch_raw == "L" || ch_raw == "R" { ch_raw.to_string() } else { "BOTH".to_string() };
            let empty = Value::Object(Default::default());
            let p = stage.get("parameters").unwrap_or(&empty);
            let bands: Vec<Band> = (0..15).map(|b| band_of(p, b)).collect();
            current.blocks.push(StageView {
                idx,
                enabled: truthy(stage.get("enabled")),
                channel,
                bands,
            });
        }
    }
    if current.section_idx.is_some() || !current.blocks.is_empty() {
        groups.push(current);
    }
    (true, groups)
}

fn bridge_preset(window: &Window) -> Option<Value> {
    let w = dom::window_js(window);
    let bridge = dom::reflect_get(&w, "__peqBridge");
    if bridge.is_null() || bridge.is_undefined() {
        return None;
    }
    let text = dom::call_method(&bridge, "getPresetJson", &[])?.as_string()?;
    serde_json::from_str(&text).ok()
}

fn bridge_call(window: &Window, name: &str, args: &[JsValue]) {
    let w = dom::window_js(window);
    let _ = dom::call_method(&w, name, args);
}

fn prune_cards(groups: &[Group]) {
    let valid: HashSet<usize> = groups.iter().flat_map(|g| g.blocks.iter().map(|b| b.idx)).collect();
    ROWS.with_borrow(|rows| {
        if let Some(rows) = rows {
            rows.near.borrow_mut().retain(|k, _| valid.contains(k));
        }
    });
}

fn refresh(window: &Window, has_preset: RwSignal<bool>, groups: RwSignal<Vec<Group>>) {
    let preset = bridge_preset(window);
    let (has, gs) = parse_groups(preset.as_ref());
    prune_cards(&gs);
    has_preset.set(has);
    groups.set(gs);
}

fn js_idx(i: usize) -> JsValue {
    JsValue::from_f64(i as f64)
}

fn row_view(idx: usize, b: usize, band: &Band, window: Window) -> impl IntoView {
    let no_gain = is_no_gain(&band.t);
    view! {
        <tr
            id=format!("peq-row-{idx}-{b}")
            class=if band.enabled {
                "bg-white/[0.03] hover:bg-white/[0.07] transition"
            } else {
                "bg-transparent opacity-50 hover:bg-white/[0.07] transition"
            }
        >
            <td class="py-1.5 px-3 font-mono tabular-nums text-[11px] text-slate-300/75">
                {format!("#{:02}", b + 1)}
            </td>
            <td class="py-1.5 px-2">
                <input
                    id=format!("peq-en-{idx}-{b}")
                    type="checkbox"
                    checked=band.enabled
                    on:input={
                        let window = window.clone();
                        move |ev| {
                            let v = event_target_checked(&ev);
                            bridge_call(&window, "updatePeqBand", &[js_idx(idx), js_idx(b), JsValue::from_str("e"), JsValue::from_bool(v)]);
                        }
                    }
                    class="w-3.5 h-3.5 rounded accent-purple-400 cursor-pointer"
                />
            </td>
            <td class="py-1.5 px-2">
                <select
                    id=format!("peq-type-{idx}-{b}")
                    on:input={
                        let window = window.clone();
                        move |ev| {
                            let v = event_target_value(&ev);
                            bridge_call(&window, "updatePeqBand", &[js_idx(idx), js_idx(b), JsValue::from_str("t"), JsValue::from_str(&v)]);
                        }
                    }
                    class="lg-input px-2 py-1 text-[11px] font-mono"
                >
                    {FILTER_TYPES.iter().map(|(code, label)| {
                        view! {
                            <option value=*code selected=band.t == *code>
                                {*label}
                            </option>
                        }
                    }).collect::<Vec<_>>()}
                </select>
            </td>
            <td class="py-1.5 px-2">
                <div class="flex items-center gap-1.5">
                    <input
                        id=format!("peq-freq-{idx}-{b}")
                        type="number"
                        min="1"
                        max="24000"
                        step="1"
                        value=fmt_freq(band.f)
                        on:input={
                            let window = window.clone();
                            move |ev| {
                                let v: f64 = event_target_value(&ev).parse().unwrap_or(f64::NAN);
                                if v.is_finite() && v > 0.0 {
                                    bridge_call(&window, "updatePeqBand", &[js_idx(idx), js_idx(b), JsValue::from_str("f"), JsValue::from_f64(v)]);
                                }
                            }
                        }
                        class="lg-input w-20 px-2 py-1 text-xs font-mono tabular-nums"
                    />
                    <span class="text-[10px] text-slate-400">"Hz"</span>
                </div>
            </td>
            <td class="py-1.5 px-2">
                <div class="flex items-center gap-1.5">
                    <button
                        type="button"
                        disabled=no_gain
                        on:click={
                            let window = window.clone();
                            move |_| {
                                bridge_call(&window, "stepPeqGain", &[js_idx(idx), js_idx(b), JsValue::from_f64(-0.5)]);
                            }
                        }
                        class="lg-btn px-2 py-0.5 disabled:opacity-30 text-slate-100 font-mono text-xs"
                    >
                        "−"
                    </button>
                    <input
                        id=format!("peq-gain-{idx}-{b}")
                        type="number"
                        min="-36"
                        max="36"
                        step="0.1"
                        disabled=no_gain
                        value=format!("{:.2}", band.g)
                        on:input={
                            let window = window.clone();
                            move |ev| {
                                let v: f64 = event_target_value(&ev).parse().unwrap_or(f64::NAN);
                                if v.is_finite() {
                                    bridge_call(&window, "updatePeqBand", &[js_idx(idx), js_idx(b), JsValue::from_str("g"), JsValue::from_f64(v)]);
                                }
                            }
                        }
                        class="lg-input w-18 disabled:opacity-40 px-2 py-1 text-xs font-mono tabular-nums"
                    />
                    <button
                        type="button"
                        disabled=no_gain
                        on:click={
                            let window = window.clone();
                            move |_| {
                                bridge_call(&window, "stepPeqGain", &[js_idx(idx), js_idx(b), JsValue::from_f64(0.5)]);
                            }
                        }
                        class="lg-btn px-2 py-0.5 disabled:opacity-30 text-slate-100 font-mono text-xs"
                    >
                        "+"
                    </button>
                </div>
            </td>
            <td class="py-1.5 px-2">
                <input
                    id=format!("peq-q-{idx}-{b}")
                    type="number"
                    min="0.05"
                    max="40"
                    step="0.05"
                    value=format!("{:.3}", band.q)
                    on:input={
                        let window = window.clone();
                        move |ev| {
                            let v: f64 = event_target_value(&ev).parse().unwrap_or(f64::NAN);
                            if v.is_finite() && v > 0.0 {
                                bridge_call(&window, "updatePeqBand", &[js_idx(idx), js_idx(b), JsValue::from_str("q"), JsValue::from_f64(v)]);
                            }
                        }
                    }
                    class="lg-input w-18 px-2 py-1 text-xs font-mono tabular-nums"
                />
            </td>
            <td class="py-1.5 px-3 text-right">
                <button
                    type="button"
                    on:click={
                        let window = window.clone();
                        move |_| {
                            bridge_call(&window, "resetPeqBand", &[js_idx(idx), js_idx(b)]);
                        }
                    }
                    class="lg-btn px-2.5 py-0.5 text-[11px] font-mono text-slate-200"
                    title="Reset band to original/0 dB"
                >
                    "Reset"
                </button>
            </td>
        </tr>
    }
}

fn channel_badge(ch: &str) -> (&'static str, &'static str) {
    match ch {
        "L" => ("LEFT ONLY (L)", "lg-pill px-2.5 py-0.5 text-[10px] font-mono font-bold bg-cyan-400/20 text-cyan-200 border-cyan-300/40"),
        "R" => ("RIGHT ONLY (R)", "lg-pill px-2.5 py-0.5 text-[10px] font-mono font-bold bg-orange-400/20 text-orange-200 border-orange-300/40"),
        _ => ("STEREO (L+R)", "lg-pill px-2.5 py-0.5 text-[10px] font-mono font-bold bg-emerald-400/[0.18] text-emerald-200 border-emerald-300/35"),
    }
}

/// The rows of an EQ card are 420 elements, and a preset has five cards with one or
/// two rows in view: a card gets its rows when it comes near the visible part.
struct Rows {
    observer: IntersectionObserver,
    near: RefCell<BTreeMap<usize, RwSignal<bool>>>,
}

thread_local! {
    static ROWS: RefCell<Option<Rows>> = const { RefCell::new(None) };
}

const NEAR: &str = "400px 0px";
/// Height of a card's table, for a card without its rows.
const TABLE: &str = "min-height:621px";

fn watch_cards(container: &Element) {
    let seen = Closure::<dyn FnMut(js_sys::Array)>::new(|entries: js_sys::Array| {
        for entry in entries.iter().filter_map(|e| e.dyn_into::<IntersectionObserverEntry>().ok()).filter(|e| e.is_intersecting()) {
            let card = entry.target();
            let near = card.get_attribute("data-stage").and_then(|i| i.parse().ok()).and_then(|i: usize| {
                ROWS.with_borrow(|rows| {
                    let rows = rows.as_ref()?;
                    rows.observer.unobserve(&card);
                    rows.near.borrow().get(&i).copied()
                })
            });
            if let Some(near) = near {
                near.set(true);
            }
        }
    });
    let options = IntersectionObserverInit::new();
    options.set_root_margin(NEAR);
    if let Ok(Some(scroller)) = container.closest(".drawer-body") {
        options.set_root(Some(&scroller));
    }
    if let Ok(observer) = IntersectionObserver::new_with_options(seen.as_ref().unchecked_ref(), &options) {
        ROWS.set(Some(Rows { observer, near: RefCell::default() }));
    }
    seen.forget();
}

/// Before the cards are built anew.
fn forget_cards() {
    ROWS.with_borrow(|rows| {
        if let Some(rows) = rows {
            rows.observer.disconnect();
        }
    });
}

/// Whether the card has its rows. One that had them keeps them when it is built anew.
fn near_signal(idx: usize) -> RwSignal<bool> {
    ROWS.with_borrow(|rows| {
        let Some(rows) = rows else { return RwSignal::new(true) };
        let before = rows.near.borrow().get(&idx).and_then(|n| n.try_get_untracked()).unwrap_or(false);
        let near = RwSignal::new(before);
        rows.near.borrow_mut().insert(idx, near);
        near
    })
}

/// The bands as they are now: edits change the preset, not the cards' own copy.
fn current_rows(idx: usize, window: &Window) -> Vec<impl IntoView> {
    let preset = bridge_preset(window);
    let stage = preset.as_ref().and_then(|p| p.get("pipeline")?.get(idx));
    let empty = Value::Object(Default::default());
    let p = stage.and_then(|s| s.get("parameters")).unwrap_or(&empty);
    (0..15).map(|b| row_view(idx, b, &band_of(p, b), window.clone())).collect()
}

fn block_view(s: &StageView, window: Window) -> impl IntoView {
    let idx = s.idx;
    let near = near_signal(idx);
    let card = NodeRef::<Div>::new();
    card.on_load(move |el| {
        if !near.get_untracked() {
            ROWS.with_borrow(|rows| {
                if let Some(rows) = rows {
                    rows.observer.observe(&el);
                }
            });
        }
    });
    let (badge_text, badge_cls) = channel_badge(&s.channel);
    let active = s.bands.iter().filter(|b| b.enabled).count();
    let rows = {
        let window = window.clone();
        move || near.get().then(|| current_rows(idx, &window))
    };
    view! {
        <div class="lg-subcard overflow-hidden" data-stage=idx.to_string() node_ref=card>
            <div class="flex flex-wrap items-center justify-between gap-2 px-4 py-3 bg-white/[0.04] border-b border-white/10">
                <div class="flex flex-wrap items-center gap-2.5">
                    <input
                        type="checkbox"
                        checked=s.enabled
                        on:input={
                            let window = window.clone();
                            move |ev| {
                                let v = event_target_checked(&ev);
                                bridge_call(&window, "togglePipelineStage", &[js_idx(idx), JsValue::from_bool(v)]);
                            }
                        }
                        class="w-4 h-4 rounded accent-purple-400 cursor-pointer"
                    />
                    <span class="text-xs font-semibold text-white">{format!("15Band PEQ #{}", idx + 1)}</span>
                    <span class=badge_cls>{badge_text}</span>
                    <span
                        id=format!("peq-active-count-{idx}")
                        class="lg-pill px-2.5 py-0.5 text-[11px] font-mono text-purple-200"
                    >
                        {format!("{active} / 15 Filters Active")}
                    </span>
                </div>
                <div class="flex items-center gap-2 text-xs">
                    <label class="text-[11px] text-slate-300/75">"Channel:"</label>
                    <select
                        on:input={
                            let window = window.clone();
                            move |ev| {
                                let v = event_target_value(&ev);
                                bridge_call(&window, "changePeqChannel", &[js_idx(idx), JsValue::from_str(&v)]);
                            }
                        }
                        class="lg-input px-2.5 py-1 text-xs font-mono"
                    >
                        <option value="BOTH" selected=s.channel == "BOTH">"Stereo (L+R)"</option>
                        <option value="L" selected=s.channel == "L">"Left Only (L)"</option>
                        <option value="R" selected=s.channel == "R">"Right Only (R)"</option>
                    </select>
                    <button
                        type="button"
                        on:click={
                            let window = window.clone();
                            move |_| {
                                bridge_call(&window, "removePipelineStage", &[js_idx(idx)]);
                            }
                        }
                        class="lg-btn lg-btn-rose px-3 py-1 text-[11px]"
                    >
                        "Remove"
                    </button>
                </div>
            </div>
            <div class="overflow-x-auto" style=move || if near.get() { "" } else { TABLE }>
                <table class="w-full text-left border-collapse text-xs">
                    <thead>
                        <tr class="bg-black/20 text-slate-300/80 border-b border-white/10 text-[11px] font-mono">
                            <th class="py-2.5 px-3">"Band"</th>
                            <th class="py-2.5 px-2">"On"</th>
                            <th class="py-2.5 px-2">"Filter Type"</th>
                            <th class="py-2.5 px-2">"Frequency"</th>
                            <th class="py-2.5 px-2">"Gain (dB)"</th>
                            <th class="py-2.5 px-2">"Q Factor"</th>
                            <th class="py-2.5 px-3 text-right">"Action"</th>
                        </tr>
                    </thead>
                    <tbody class="divide-y divide-white/[0.06]">{rows}</tbody>
                </table>
            </div>
        </div>
    }
}

fn group_view(g: &Group, window: Window) -> impl IntoView {
    let header: Option<AnyView> = match g.section_idx {
        Some(sidx) => {
            let win1 = window.clone();
            let win2 = window.clone();
            let win3 = window.clone();
            let title_val = g.title.clone();
            Some(view! {
                <div class="lg-trough flex flex-wrap items-center justify-between gap-2 rounded-2xl px-4 py-2.5">
                    <div class="flex items-center gap-2.5">
                        <input
                            type="checkbox"
                            checked=g.enabled
                            on:input=move |ev| {
                                let v = event_target_checked(&ev);
                                bridge_call(&win1, "toggleSectionEnabled", &[js_idx(sidx), JsValue::from_bool(v)]);
                            }
                            class="w-4 h-4 rounded accent-purple-400 cursor-pointer"
                            title="Enable/Bypass entire Section"
                        />
                        <span class="lg-pill text-[10px] font-mono uppercase tracking-wider px-2.5 py-0.5 bg-purple-400/20 text-purple-200 border-purple-300/40">
                            "Section"
                        </span>
                        <input
                            type="text"
                            value=title_val
                            on:change=move |ev| {
                                let v = event_target_value(&ev);
                                bridge_call(&win2, "renameSection", &[js_idx(sidx), JsValue::from_str(&v)]);
                            }
                            class="lg-input px-3 py-1 text-xs font-semibold text-white"
                        />
                    </div>
                    <div class="flex items-center gap-2.5 text-xs">
                        <span class="font-mono text-[11px] text-slate-300/80">
                            {format!("{} PEQ Effect{}", g.blocks.len(), if g.blocks.len() == 1 { "" } else { "s" })}
                        </span>
                        <button
                            type="button"
                            on:click=move |_| {
                                bridge_call(&win3, "removePipelineStage", &[js_idx(sidx)]);
                            }
                            class="lg-btn lg-btn-rose px-3 py-1 text-[11px]"
                        >
                            "Delete Section"
                        </button>
                    </div>
                </div>
            }.into_any())
        }
        None => None,
    };
    let blocks: Vec<_> = g.blocks.iter().map(|s| block_view(s, window.clone())).collect();
    view! {
        <div class="space-y-3">
            {header}
            {blocks}
        </div>
    }
}

// ---------------------------------------------------------------------------
// APO overlay section (second mount into #apoWorkbenchContainer; markup
// mirrors js/peq-workbench.js renderPeqWorkbench APO block, edits via
// window.toggleApoEnabled/updateApoPreamp/addApoFilterRow/
// updateApoFilter/removeApoFilter).
// ---------------------------------------------------------------------------

#[derive(Clone, Debug)]
struct ApoFilter {
    enabled: bool,
    ftype: String,
    f0: f64,
    gain: f64,
    q: f64,
    channel: String,
}

#[derive(Clone, Debug)]
struct ApoView {
    enabled: bool,
    preamp: f64,
    filters: Vec<ApoFilter>,
}

fn parse_apo(v: Option<&Value>) -> ApoView {
    let Some(v) = v else {
        return ApoView { enabled: false, preamp: 0.0, filters: Vec::new() };
    };
    let preamp_raw = num(v.get("preampDb"));
    let preamp = if preamp_raw == 0.0 || preamp_raw.is_nan() { 0.0 } else { preamp_raw };
    let filters = v
        .get("filters")
        .and_then(|f| f.as_array())
        .map(|arr| {
            arr.iter()
                .map(|f| ApoFilter {
                    enabled: truthy(f.get("enabled")),
                    ftype: f.get("type").and_then(|x| x.as_str()).unwrap_or("pk").to_string(),
                    f0: num(f.get("f0")),
                    gain: num(f.get("gainDb")),
                    q: num(f.get("q")),
                    channel: f
                        .get("channel")
                        .and_then(|x| x.as_str())
                        .filter(|s| !s.is_empty())
                        .unwrap_or("BOTH")
                        .to_string(),
                })
                .collect()
        })
        .unwrap_or_default();
    ApoView { enabled: truthy(v.get("enabled")), preamp, filters }
}

fn bridge_apo(window: &Window) -> Option<Value> {
    let w = dom::window_js(window);
    let bridge = dom::reflect_get(&w, "__peqBridge");
    if bridge.is_null() || bridge.is_undefined() {
        return None;
    }
    let text = dom::call_method(&bridge, "getApoJson", &[])?.as_string()?;
    serde_json::from_str(&text).ok()
}

fn refresh_apo(window: &Window, apo: RwSignal<ApoView>) {
    apo.set(parse_apo(bridge_apo(window).as_ref()));
}

fn num_str(v: f64) -> String {
    if v.fract() == 0.0 && v.abs() < 9.0e15 {
        format!("{}", v as i64)
    } else {
        format!("{v}")
    }
}

const APO_TYPES: [(&str, &str); 6] = [
    ("pk", "PK"),
    ("ls", "LS"),
    ("hs", "HS"),
    ("lp", "LP"),
    ("hp", "HP"),
    ("no", "NO"),
];

fn apo_row_view(i: usize, f: &ApoFilter, window: Window) -> impl IntoView {
    view! {
        <tr
            id=format!("apo-row-{i}")
            class=if f.enabled {
                "bg-white/[0.02] hover:bg-white/[0.06] transition"
            } else {
                "opacity-50 hover:bg-white/[0.06] transition"
            }
        >
            <td class="py-1.5 px-3 font-mono text-slate-300/75">{i + 1}</td>
            <td class="py-1.5 px-2">
                <input
                    type="checkbox"
                    checked=f.enabled
                    on:input={
                        let window = window.clone();
                        move |ev| {
                            let v = event_target_checked(&ev);
                            bridge_call(&window, "updateApoFilter", &[js_idx(i), JsValue::from_str("enabled"), JsValue::from_bool(v)]);
                        }
                    }
                    class="w-3.5 h-3.5 rounded accent-amber-400 cursor-pointer"
                />
            </td>
            <td class="py-1.5 px-2">
                <select
                    on:input={
                        let window = window.clone();
                        move |ev| {
                            let v = event_target_value(&ev);
                            bridge_call(&window, "updateApoFilter", &[js_idx(i), JsValue::from_str("channel"), JsValue::from_str(&v)]);
                        }
                    }
                    class="lg-input px-2 py-1 font-mono text-[11px]"
                >
                    <option value="BOTH" selected=f.channel == "BOTH">"L+R"</option>
                    <option value="L" selected=f.channel == "L">"L"</option>
                    <option value="R" selected=f.channel == "R">"R"</option>
                </select>
            </td>
            <td class="py-1.5 px-2">
                <select
                    on:input={
                        let window = window.clone();
                        move |ev| {
                            let v = event_target_value(&ev);
                            bridge_call(&window, "updateApoFilter", &[js_idx(i), JsValue::from_str("type"), JsValue::from_str(&v)]);
                        }
                    }
                    class="lg-input px-2 py-1 font-mono text-[11px]"
                >
                    {APO_TYPES.iter().map(|(code, label)| {
                        view! {
                            <option value=*code selected=f.ftype == *code>
                                {*label}
                            </option>
                        }
                    }).collect::<Vec<_>>()}
                </select>
            </td>
            <td class="py-1.5 px-2">
                <input
                    type="number"
                    min="1"
                    max="24000"
                    step="1"
                    value=num_str(f.f0)
                    on:change={
                        let window = window.clone();
                        move |ev| {
                            let v: f64 = event_target_value(&ev).parse().unwrap_or(f64::NAN);
                            if v.is_finite() && v > 0.0 {
                                bridge_call(&window, "updateApoFilter", &[js_idx(i), JsValue::from_str("f0"), JsValue::from_f64(v)]);
                            }
                        }
                    }
                    class="lg-input w-20 px-2 py-1 font-mono tabular-nums"
                />
            </td>
            <td class="py-1.5 px-2">
                <input
                    type="number"
                    min="-36"
                    max="36"
                    step="0.1"
                    value=num_str(f.gain)
                    on:change={
                        let window = window.clone();
                        move |ev| {
                            let v: f64 = event_target_value(&ev).parse().unwrap_or(f64::NAN);
                            if v.is_finite() {
                                bridge_call(&window, "updateApoFilter", &[js_idx(i), JsValue::from_str("gainDb"), JsValue::from_f64(v)]);
                            }
                        }
                    }
                    class="lg-input w-18 px-2 py-1 font-mono tabular-nums"
                />
            </td>
            <td class="py-1.5 px-2">
                <input
                    type="number"
                    min="0.05"
                    max="40"
                    step="0.05"
                    value=num_str(f.q)
                    on:change={
                        let window = window.clone();
                        move |ev| {
                            let v: f64 = event_target_value(&ev).parse().unwrap_or(f64::NAN);
                            if v.is_finite() && v > 0.0 {
                                bridge_call(&window, "updateApoFilter", &[js_idx(i), JsValue::from_str("q"), JsValue::from_f64(v)]);
                            }
                        }
                    }
                    class="lg-input w-18 px-2 py-1 font-mono tabular-nums"
                />
            </td>
            <td class="py-1.5 px-3 text-right">
                <button
                    type="button"
                    on:click={
                        let window = window.clone();
                        move |_| {
                            bridge_call(&window, "removeApoFilter", &[js_idx(i)]);
                        }
                    }
                    class="lg-btn lg-btn-rose px-2.5 py-0.5"
                >
                    "×"
                </button>
            </td>
        </tr>
    }
}

fn apo_view(apo: &ApoView, window: Window) -> impl IntoView {
    let rows: Vec<_> = apo
        .filters
        .iter()
        .enumerate()
        .map(|(i, f)| apo_row_view(i, f, window.clone()))
        .collect();
    let win_add = window.clone();
    let win_pre = window.clone();
    let win_en = window.clone();
    view! {
        <div class="lg-trough flex flex-wrap items-center justify-between gap-3 rounded-2xl p-3.5">
            <div class="flex flex-wrap items-center gap-3.5">
                <label class="inline-flex items-center gap-2 text-xs font-semibold text-white cursor-pointer">
                    <input
                        type="checkbox"
                        checked=apo.enabled
                        on:input=move |ev| {
                            let v = event_target_checked(&ev);
                            bridge_call(&win_en, "toggleApoEnabled", &[JsValue::from_bool(v)]);
                        }
                        class="w-4 h-4 rounded accent-amber-400 cursor-pointer"
                    />
                    <span>"Enable Equalizer APO Overlay"</span>
                </label>
                <div class="flex items-center gap-1.5 text-xs font-mono">
                    <span class="text-slate-300/80">"Preamp:"</span>
                    <input
                        type="number"
                        step="0.1"
                        min="-36"
                        max="24"
                        value=format!("{:.1}", apo.preamp)
                        on:change=move |ev| {
                            let v: f64 = event_target_value(&ev).parse().unwrap_or(f64::NAN);
                            if v.is_finite() {
                                bridge_call(&win_pre, "updateApoPreamp", &[JsValue::from_f64(v)]);
                            }
                        }
                        class="lg-input w-20 px-2.5 py-1 text-amber-200 tabular-nums"
                    />
                    <span class="text-slate-300/80">"dB"</span>
                </div>
            </div>
            <button
                type="button"
                on:click=move |_| {
                    bridge_call(&win_add, "addApoFilterRow", &[]);
                }
                class="lg-btn lg-btn-amber px-3.5 py-1.5 text-xs font-semibold"
            >
                "+ Add APO Filter"
            </button>
        </div>
        {if apo.filters.is_empty() {
            view! {
                <div class="lg-subcard p-6 text-center text-xs text-slate-300/80 border-dashed border-white/15">
                    "No APO filters. Upload a " <code class="text-amber-200">".txt"</code> " above or click " <strong class="text-amber-200">"+ Add APO Filter"</strong> "."
                </div>
            }.into_any()
        } else {
            view! {
                <div class="lg-subcard overflow-x-auto">
                    <table class="w-full text-left border-collapse text-xs">
                        <thead>
                            <tr class="bg-white/[0.04] text-slate-300/80 border-b border-white/10 font-mono text-[11px]">
                                <th class="py-2.5 px-3">"#"</th>
                                <th class="py-2.5 px-2">"On"</th>
                                <th class="py-2.5 px-2">"Channel"</th>
                                <th class="py-2.5 px-2">"Type"</th>
                                <th class="py-2.5 px-2">"Freq (Hz)"</th>
                                <th class="py-2.5 px-2">"Gain (dB)"</th>
                                <th class="py-2.5 px-2">"Q"</th>
                                <th class="py-2.5 px-3 text-right">"Remove"</th>
                            </tr>
                        </thead>
                        <tbody class="divide-y divide-white/[0.06]">{rows}</tbody>
                    </table>
                </div>
            }.into_any()
        }}
    }
}

pub fn init(window: &Window) -> bool {
    let Some(doc) = window.document() else {
        return false;
    };
    let Some(container) = dom::by_id(&doc, "effeTuneWorkbenchContainer") else {
        return false;
    };
    // Bridge must exist (peq-workbench.js classic script ran first).
    let w_js = dom::window_js(window);
    let bridge = dom::reflect_get(&w_js, "__peqBridge");
    if bridge.is_null() || bridge.is_undefined() {
        return false;
    }
    let Ok(container_el) = container.dyn_into::<HtmlElement>() else {
        return false;
    };
    container_el.set_text_content(Some(""));
    watch_cards(&container_el);

    let has_preset = RwSignal::new(false);
    let groups = RwSignal::new(Vec::<Group>::new());
    let apo = RwSignal::new(parse_apo(None));
    refresh(window, has_preset, groups);
    refresh_apo(window, apo);

    // Structural-refresh hook for renderPeqWorkbench delegation.
    let win_c = window.clone();
    let cb = Closure::wrap(Box::new(move || {
        refresh(&win_c, has_preset, groups);
        refresh_apo(&win_c, apo);
    }) as Box<dyn Fn()>);
    let cb_js: JsValue = cb.as_ref().unchecked_ref::<js_sys::Function>().clone().into();
    dom::reflect_set(&w_js, "__peqIslandRefresh", &cb_js);
    cb.forget();

    // Page-lifetime mount: forgetting the handle prevents drop-unmount.
    let handle = leptos::mount::mount_to(
        container_el,
        move || {
            view! {
                <Show
                    when=move || has_preset.get()
                    fallback=move || {
                        view! {
                            <div class="lg-subcard p-8 text-center space-y-2 border-dashed border-white/15">
                                <p class="text-sm font-semibold text-white">"No preset loaded"</p>
                                <p class="text-xs text-slate-300/80">
                                    "Upload a " <code class="text-purple-200">".effetune_preset"</code> " above, or add a 15-band PEQ to start."
                                </p>
                            </div>
                        }
                    }
                >
                    <Show
                        when=move || !groups.get().is_empty()
                        fallback=move || {
                            view! {
                                <div class="lg-subcard p-6 text-center text-xs text-slate-300/80 border-dashed border-white/15">
                                    "Loaded preset has no " <code class="text-purple-200">"15Band PEQ"</code> " blocks. Click " <strong class="text-purple-200">" + Add 15-Band PEQ"</strong> " to insert one."
                                </div>
                            }
                        }
                    >
                        {move || {
                            let win_inner = web_sys::window().expect("browser window");
                            forget_cards();
                            groups
                                .get()
                                .iter()
                                .map(|g| {
                                    let w = win_inner.clone();
                                    group_view(g, w)
                                })
                                .collect::<Vec<_>>()
                        }}
                    </Show>
                </Show>
            }
        },
    );
    std::mem::forget(handle);
    // Flush boot-stub queue (calls that raced module registration).
    {
        let wj = dom::window_js(window);
        if dom::reflect_get(&wj, "__peqRenderQueued").as_bool() == Some(true) {
            dom::reflect_set(&wj, "__peqRenderQueued", &JsValue::from_bool(false));
            refresh(window, has_preset, groups);
        }
    }

    // APO overlay mount (same delegation refresh drives both signals).
    if let Some(apo_container) = dom::by_id(&doc, "apoWorkbenchContainer") {
        if let Ok(apo_el) = apo_container.dyn_into::<HtmlElement>() {
            apo_el.set_text_content(Some(""));
            let handle2 = leptos::mount::mount_to(
                apo_el,
                move || {
                    view! {
                        {move || {
                            let w = web_sys::window().expect("browser window");
                            apo_view(&apo.get(), w)
                        }}
                    }
                },
            );
            std::mem::forget(handle2);
        }
    }
    true
}
