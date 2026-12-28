//! The preset's stages as a list (all but the PEQ's own workbench), and edits of
//! their parameters.

use std::fmt::Write;

use app_core::parsers;
use js_sys::Set;
use serde_json::json;
use wasm_bindgen::JsCast;

use super::{brir, calc, files};
use crate::{args, js::*, obj};

/// Give the stage a full set of band parameters, in place.
pub fn normalize_peq(stage: &J) {
    let mut v = stage.value();
    parsers::normalize_peq_stage(&mut v);
    let full = from_value(&v);
    let p = stage.get("parameters");
    if p.truthy() {
        p.assign(&full.get("parameters"));
    } else {
        stage.set("parameters", full.get("parameters"));
    }
    if !stage.bool("_origParams") {
        stage.set("_origParams", full.get("_origParams"));
    }
}

pub fn new_peq() -> J {
    let stage = from_value(&json!({ "name": "15Band PEQ", "enabled": true, "parameters": { "mg": 0 } }));
    normalize_peq(&stage);
    stage
}

pub fn is_peq(stage: &J) -> bool {
    matches!(stage.str("name").as_str(), "15Band PEQ" | "PEQ")
}

pub fn stage_at(i: usize) -> Option<J> {
    state().at("preset.pipeline").idx(i).opt()
}

/// The preset's pipeline; makes a preset if there is none.
pub fn ensure() -> J {
    let s = state();
    if !s.bool("preset") {
        s.set("preset", from_value(&json!({ "name": "Custom preset", "pipeline": [] })));
        s.set("presetFileName", "Custom preset");
    }
    let preset = s.get("preset");
    if !js_sys::Array::is_array(&preset.get("pipeline").0) {
        preset.set("pipeline", js_sys::Array::new());
    }
    preset.get("pipeline")
}

/// Run `f` without the page jumping when the workbench changes its height.
pub fn keep_scroll(f: impl FnOnce()) {
    crate::peq_handlers::keep_scroll(f);
}

pub fn render_workbench() {
    win().call("renderPeqWorkbench", &[]);
}

fn escape(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;")
}

fn number(p: &J, key: &str, default: f64) -> f64 {
    let v = p.get(key).number();
    if v == 0.0 || v.is_nan() { default } else { v }
}

const ROW: &str = "flex flex-wrap items-center justify-between gap-1.5 px-3 py-1.5 rounded-2xl bg-white/[0.045] border border-white/10 hover:border-white/25 transition text-xs";
const CHECKED: [&str; 2] = ["", "checked"];

fn stage_check(i: usize, on: bool, accent: &str) -> String {
    format!(r#"<input type="checkbox" {} data-act="stage" data-i="{i}" class="w-3.5 h-3.5 rounded {accent} cursor-pointer" />"#, CHECKED[on as usize])
}

/// A number field for one parameter. `scale`: shown value / stored value.
#[allow(clippy::too_many_arguments)]
fn field(i: usize, key: &str, shown: &str, min: f64, max: f64, step: f64, scale: f64, look: &str, title: &str) -> String {
    format!(
        r#"<input type="number" min="{min}" max="{max}" step="{step}" value="{shown}" data-act="param" data-i="{i}" data-key="{}" data-scale="{scale}" class="lg-input {look} py-0.5 text-right" title="{title}" />"#,
        escape(key)
    )
}

fn row(i: usize, on: bool, name: &str, accent: &str, controls: &str) -> String {
    format!(
        r#"<div class="{ROW}"><label class="flex items-center gap-2 min-w-0 cursor-pointer">{}<span class="font-medium text-white truncate">{}</span></label><div class="flex items-center gap-1 font-mono text-[11px] shrink-0">{controls}</div></div>"#,
        stage_check(i, on, accent), escape(name)
    )
}

fn unit(text: &str) -> String {
    format!(r#"<span class="text-slate-400">{text}</span>"#)
}

fn band_row(i: usize, b: usize, p: &J) -> String {
    let get = |k: &str| p.dynamic(&format!("{k}{b}"));
    let kind = get("t").or("pk".into()).text().to_lowercase();
    let or = |k: &str, d: f64| Some(get(k).number()).filter(|v| *v != 0.0 && !v.is_nan()).unwrap_or(d);
    let (f, g, q) = (or("f", 1000.0), or("g", 0.0), or("q", 1.0));
    let options: String = ["pk", "ls", "hs", "lp", "hp", "bp", "no", "ap"].iter()
        .map(|t| format!(r#"<option value="{t}" {}>{}</option>"#, if *t == kind { "selected" } else { "" }, t.to_uppercase()))
        .collect();
    let input = |key: &str, value: String, min: f64, max: f64, step: f64, look: &str, title: &str, off: bool| format!(
        r#"<input type="number" min="{min}" max="{max}" step="{step}" value="{value}" {} data-act="band" data-i="{i}" data-b="{b}" data-key="{key}" class="lg-input {look} px-1.5 py-0.5 text-right" title="{title}" />"#,
        if off { "disabled" } else { "" }
    );
    format!(
        r#"<div class="flex flex-wrap items-center justify-between gap-1.5 px-2 py-1 rounded-xl bg-black/25 border border-white/10 text-[10px] font-mono"><div class="flex items-center gap-1.5"><input type="checkbox" checked data-act="band" data-i="{i}" data-b="{b}" data-key="e" class="w-3 h-3 rounded accent-purple-400 cursor-pointer" /><span class="text-slate-400">#{:02}</span><select data-act="band" data-i="{i}" data-b="{b}" data-key="t" class="lg-input px-1 py-0.5 text-[10px] uppercase">{options}</select></div><div class="flex items-center gap-1">{}{}{}{}{}{}</div></div>"#,
        b + 1,
        input("f", fix(f, (f.fract() != 0.0) as u8), 1.0, 24000.0, 1.0, "w-14 text-slate-100", "Frequency (Hz)", false),
        unit("Hz"),
        input("g", fix(g, 1), -36.0, 36.0, 0.1, "w-12 text-purple-200 disabled:opacity-40", "Gain (dB)", parsers::is_non_gain_type(&kind)),
        unit("dB"), unit("Q"),
        input("q", fix(q, 2), 0.05, 40.0, 0.05, "w-12 text-sky-200", "Q Factor", false),
    )
}

fn peq_row(i: usize, stage: &J) -> String {
    normalize_peq(stage);
    let p = stage.get("parameters");
    let (tag, look) = match stage.str("channel").as_str() {
        "L" => ("L", "bg-cyan-400/20 text-cyan-200"),
        "R" => ("R", "bg-orange-400/20 text-orange-200"),
        _ => ("L+R", "bg-purple-400/20 text-purple-200"),
    };
    let active: Vec<usize> = (0..15).filter(|b| p.dynamic(&format!("e{b}")).truthy()).collect();
    let open = opened("treeExpandedPeqs").has(&(i as u32).into());
    let bands = if !open {
        String::new()
    } else {
        let rows = if active.is_empty() {
            r#"<div class="text-[10px] font-mono text-slate-400 py-1">No active bands (0/15)</div>"#.to_string()
        } else {
            active.iter().map(|&b| band_row(i, b, &p)).collect()
        };
        format!(r#"<div class="mt-1.5 ml-4 pl-2.5 border-l border-purple-300/25 space-y-1">{rows}</div>"#)
    };
    format!(
        r#"<div class="px-2.5 py-1.5 rounded-2xl bg-white/[0.04] border border-white/10 hover:border-white/25 transition text-xs"><div class="flex items-center justify-between gap-2"><div class="flex items-center gap-1.5 min-w-0"><button type="button" data-act="open-peq" data-i="{i}" class="w-4 h-4 flex items-center justify-center rounded hover:bg-white/10 text-slate-300 text-[10px]" title="Show/Hide PEQ bands">{}</button>{}<span class="font-medium text-white truncate">15Band PEQ</span><span class="px-1.5 py-0.5 rounded {look} text-[9px] font-mono">{tag}</span></div><button type="button" data-act="open-peq" data-i="{i}" class="lg-pill px-2 py-0.5 text-[10px] font-mono text-purple-200 hover:bg-purple-400/20 shrink-0">{} active</button></div>{bands}</div>"#,
        if open { "▾" } else { "▸" }, stage_check(i, stage.bool("enabled"), "accent-purple-400"), active.len(),
    )
}

fn stage_row(i: usize, stage: &J) -> String {
    let (p, on, name) = (stage.get("parameters"), stage.bool("enabled"), stage.str("name"));
    let indigo = "accent-indigo-400";
    let value = "w-16 px-2 text-indigo-200";
    let small = "w-14 px-1.5 text-indigo-200";
    let slate = "w-14 px-1.5 text-slate-200";
    match name.as_str() {
        "15Band PEQ" | "PEQ" => peq_row(i, stage),
        "IR Reverb" => {
            let wet = p.get("dw").0.as_f64().map_or(0.0, |v| v.clamp(-96.0, 12.0));
            let original = stage.at("_origIrParams.dw").0.as_f64().unwrap_or(0.0);
            let mut c = format!(
                r#"<span class="text-slate-300/75" title="Wet level (-96 to +12 dB)">Wet:</span><input type="number" min="-96" max="12" step="0.5" value="{}" data-act="wet" data-i="{i}" class="lg-input w-16 px-2 py-0.5 text-right text-sky-200" />{}"#,
                fix(wet, 1), unit("dB")
            );
            if (wet - original).abs() > 1e-4 {
                let _ = write!(c, r#"<button type="button" data-act="reset-wet" data-i="{i}" class="lg-btn px-2 py-0.5 text-[10px] text-amber-200" title="Restore original imported Wet Level ({} dB)">↺</button>"#, fix(original, 1));
            }
            row(i, on, "IR Reverb", "accent-sky-400", &c)
        }
        "Volume" => row(i, on, "Volume", indigo, &(field(i, "vl", &fix(number(&p, "vl", 0.0), 1), -60.0, 24.0, 0.1, 1.0, value, "") + &unit("dB"))),
        "Stereo Blend" => {
            let pct = round(p.f64_or("stereo", 1.0) * 100.0);
            row(i, on, "Stereo Blend", indigo, &(field(i, "stereo", &pct.to_string(), 0.0, 200.0, 1.0, 100.0, value, "") + &unit("%")))
        }
        "Stereo Balance" => row(i, on, "Stereo Balance", indigo, &(unit("bl") + &field(i, "bl", &fix(number(&p, "bl", 0.0), 2), -1.0, 1.0, 0.01, 1.0, value, ""))),
        "Tilt EQ" => row(i, on, "Tilt EQ", indigo, &[
            field(i, "f0", &round(number(&p, "f0", 1000.0)).to_string(), 20.0, 20000.0, 10.0, 1.0, slate, "Pivot Hz"), unit("Hz"),
            field(i, "sl", &fix(number(&p, "sl", 0.0), 1), -12.0, 12.0, 0.1, 1.0, small, "Slope dB/oct"), unit("dB/o"),
        ].concat()),
        "Crossfeed Filter" => row(i, on, "Crossfeed", indigo, &[
            field(i, "lv", &fix(p.f64_or("lv", -7.8), 1), -24.0, 0.0, 0.2, 1.0, small, "Level (dB)"), unit("dB"),
            field(i, "lf", &round(p.f64_or("lf", 634.0)).to_string(), 100.0, 4000.0, 10.0, 1.0, slate, "Cutoff (Hz)"), unit("Hz"),
        ].concat()),
        _ => {
            // A meter or a stage of another application: its first two numbers.
            let numbers = p.value().as_object().map(|m| {
                m.iter().filter(|(_, v)| v.is_number()).take(2)
                    .map(|(k, v)| unit(&format!("{}:", escape(k))) + &format!(
                        r#"<input type="number" step="0.1" value="{v}" data-act="param" data-i="{i}" data-key="{}" data-scale="1" class="lg-input w-14 px-1.5 py-0.5 text-right text-indigo-200" />"#, escape(k)))
                    .collect::<String>()
            }).unwrap_or_default();
            row(i, on, &name, indigo, &numbers)
        }
    }
}

fn opened(key: &str) -> Set {
    state().get(key).0.unchecked_into()
}

fn toggle_open(key: &str, i: usize) {
    let (set, i) = (opened(key), (i as u32).into());
    if !set.delete(&i) {
        set.add(&i);
    }
    render();
}

pub fn render() {
    let list = id("utilityPipelineList");
    let pipeline = state().at("preset.pipeline");
    let any = pipeline.len() > 0;
    id("bypassAllDspBtn").class("hidden", !any);
    id("enableAllDspBtn").class("hidden", !any);
    if !any {
        list.set("innerHTML", r#"<div class="text-xs text-slate-400 font-mono py-3 text-center">No preset loaded.</div>"#);
        return;
    }
    // Stages before the first section, then each section with its stages.
    let mut groups: Vec<(Option<(usize, J)>, Vec<(usize, J)>)> = vec![(None, vec![])];
    for (i, stage) in pipeline.iter().enumerate() {
        if stage.str("name") == "Section" {
            groups.push((Some((i, stage)), vec![]));
        } else if let Some(group) = groups.last_mut() {
            group.1.push((i, stage));
        }
    }
    let mut html = String::new();
    let mut shown = 0;
    for (section, stages) in &groups {
        let rows = || stages.iter().map(|(i, s)| stage_row(*i, s)).collect::<String>();
        let Some((i, section)) = section else {
            if !stages.is_empty() {
                shown += 1;
                let _ = write!(html, r#"<div class="space-y-1.5">{}</div>"#, rows());
            }
            continue;
        };
        shown += 1;
        let title = section.at("parameters.cm").or(format!("Section {shown}").into()).text();
        let closed = opened("treeCollapsedSections").has(&(*i as u32).into());
        let _ = write!(
            html,
            r#"<div class="rounded-2xl bg-white/[0.025] border border-white/10 p-2"><div class="flex items-center justify-between gap-2"><div class="flex items-center gap-1.5 min-w-0"><button type="button" data-act="open-section" data-i="{i}" class="w-4 h-4 flex items-center justify-center rounded hover:bg-white/10 text-slate-300 text-[10px]">{}</button>{}<span class="text-xs font-semibold text-purple-200 truncate">{}</span></div><span class="text-[10px] font-mono text-slate-400 shrink-0">{} item{}</span></div>{}</div>"#,
            if closed { "▸" } else { "▾" },
            stage_check(*i, section.get("enabled").0 != false, "accent-purple-400"),
            escape(&title), stages.len(), if stages.len() == 1 { "" } else { "s" },
            if closed { String::new() } else { format!(r#"<div class="mt-1.5 ml-3 pl-2.5 border-l border-white/15 space-y-1.5">{}</div>"#, rows()) },
        );
    }
    list.set("innerHTML", html);
}

fn parameters(stage: &J) -> J {
    if !stage.bool("parameters") {
        stage.set("parameters", J::object());
    }
    stage.get("parameters")
}

fn set_param(i: usize, key: &str, value: f64) {
    let Some(stage) = stage_at(i).filter(|_| value.is_finite()) else { return };
    let p = parameters(&stage);
    let _ = js_sys::Reflect::set(&p.0, &key.into(), &value.into());
    // Cut, decay and trim change the prepared BRIR.
    if stage.str("name") == "IR Reverb" && matches!(key, "dc" | "co" | "dt" | "tr") && state().bool("brirLoaded") {
        brir::analyze();
    }
    calc::recalculate(false);
}

fn toggle(i: usize, on: bool) {
    let Some(stage) = stage_at(i) else { return };
    stage.set("enabled", on);
    let name = stage.str("name");
    if name == "IR Reverb" && state().bool("brirLoaded") {
        brir::analyze();
    }
    render();
    if name == "Section" || is_peq(&stage) {
        keep_scroll(render_workbench);
    }
    calc::recalculate(false);
}

/// `None`: as imported.
fn set_wet(i: usize, db: Option<f64>) {
    let Some(stage) = stage_at(i).filter(|s| s.str("name") == "IR Reverb") else { return };
    let db = match db {
        Some(db) if !db.is_finite() => return,
        Some(db) => (round(db * 10.0) / 10.0).clamp(-96.0, 12.0),
        None => stage.at("_origIrParams.dw").0.as_f64().unwrap_or(0.0),
    };
    parameters(&stage).set("dw", db);
    render();
    calc::recalculate(false);
}

fn add(kind: &str) {
    let defaults = match kind {
        "Volume" => json!({ "vl": 0 }),
        "IR Reverb" => json!({ "dw": -15, "de": true, "dl": 0, "pd": 0, "dc": false, "co": 0, "dt": 100, "tr": 100 }),
        "Tilt EQ" => json!({ "f0": 1000, "sl": 0 }),
        "Stereo Blend" => json!({ "stereo": 1 }),
        "Stereo Balance" => json!({ "bl": 0 }),
        "Crossfeed Filter" => json!({ "lv": -7.8, "lf": 634, "dl": 0.3 }),
        _ => return,
    };
    let stage = obj! { "name" => kind, "enabled" => true, "parameters" => from_value(&defaults) };
    if kind == "IR Reverb" {
        stage.set("_origIrParams", from_value(&defaults));
    }
    ensure().push(stage);
    if state().bool("brirLoaded") {
        brir::analyze();
    }
    files::refresh_all();
    toast(&format!("Added {kind} stage (appended at the end of the pipeline)."), "success");
}

fn add_section() {
    let pipeline = ensure();
    let n = pipeline.iter().filter(|s| s.str("name") == "Section").count() + 1;
    pipeline.push(from_value(&json!({ "name": "Section", "enabled": true, "parameters": { "cm": format!("Section {n}") } })));
    files::sync_slots();
    keep_scroll(render_workbench);
    calc::recalculate(false);
}

fn add_peq() {
    ensure().push(new_peq());
    files::sync_slots();
    keep_scroll(render_workbench);
    calc::recalculate(false);
    toast("Added new 15-Band PEQ effect block.", "success");
}

fn enable_all(on: bool) {
    let pipeline = state().at("preset.pipeline");
    if !pipeline.truthy() {
        return;
    }
    for stage in pipeline.iter().filter(|s| on || s.str("name") != "Section") {
        stage.set("enabled", on);
    }
    render();
    render_workbench();
    calc::recalculate(false);
}

fn act(e: &J, clicked: bool) {
    let el = e.get("target").call("closest", args!["[data-act]"]);
    let data = el.get("dataset");
    let index = |key: &str| data.str(key).parse::<usize>().ok();
    let Some(i) = index("i") else { return };
    let number = || parse_float(&el.str("value"));
    match (data.str("act").as_str(), clicked) {
        ("open-section", true) => toggle_open("treeCollapsedSections", i),
        ("open-peq", true) => toggle_open("treeExpandedPeqs", i),
        ("reset-wet", true) => set_wet(i, None),
        ("stage", false) => toggle(i, el.bool("checked")),
        ("wet", false) => set_wet(i, Some(number())),
        ("param", false) => {
            let limit = |key: &str, open: f64| Some(parse_float(&el.str(key))).filter(|v| v.is_finite()).unwrap_or(open);
            let v = number().max(limit("min", f64::NEG_INFINITY)).min(limit("max", f64::INFINITY));
            if number().is_finite() {
                set_param(i, &data.str("key"), v / parse_float(&data.str("scale")));
            }
        }
        ("band", false) => {
            let Some(b) = index("b") else { return };
            let key = data.str("key");
            let value: J = match key.as_str() {
                "e" => el.get("checked"),
                "t" => el.get("value"),
                _ => number().into(),
            };
            win().call("updatePeqBand", args![i as u32, b as u32, key.as_str(), value]);
            if key == "e" {
                render();
            }
        }
        _ => {}
    }
}

pub fn init() {
    let list = id("utilityPipelineList");
    list.on("click", |e| act(&e, true));
    list.on("change", |e| act(&e, false));
    id("addSectionBtn").on("click", |_| add_section());
    id("addPeqBlockBtn").on("click", |_| add_peq());
    id("bypassAllDspBtn").on("click", |_| enable_all(false));
    id("enableAllDspBtn").on("click", |_| enable_all(true));
    for button in doc().all("[data-add-stage]") {
        button.clone().on("click", move |_| add(&button.at("dataset.addStage").text()));
    }
    expose("renderUtilityPipelineList", |_| {
        render();
        DONE
    });
    expose("normalizePeqStageParameters", |[stage, ..]| {
        normalize_peq(&stage);
        DONE
    });
}
