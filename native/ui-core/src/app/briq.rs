//! Playback engine: the preset's stages as a briq chain, compiled here
//! (`briq::compiler`) and run by the briq core in an AudioWorklet node. Failures
//! are errors; there is no other engine to fall back to.

use std::{cell::{Cell, RefCell}, collections::HashMap, rc::Rc};

use briq::compiler::{compile_program, Compiled};
use futures_channel::oneshot;
use futures_util::future::{select, Either};
use js_sys::Float32Array;
use serde_json::{json, Value};
use wasm_bindgen::JsCast;

use super::{brir, cores, live, state::sample_rate};
use crate::{args, js::*, obj};

const LATENCIES: [i64; 5] = [0, 128, 256, 512, 1024];

thread_local! {
    static BYTES: RefCell<Option<J>> = const { RefCell::new(None) };
    static MODULE: RefCell<Option<J>> = const { RefCell::new(None) };
    static DROP: Cell<Option<gloo_timers::callback::Timeout>> = const { Cell::new(None) };
    // The latest prepared impulse responses, newest last: that of the loaded BRIR and
    // while a blind test runs the ones it switches between.
    static IRS: RefCell<Vec<(String, J)>> = const { RefCell::new(Vec::new()) };
    static MODULES: js_sys::WeakMap = js_sys::WeakMap::new();
    static RAW_IDS: js_sys::WeakMap = js_sys::WeakMap::new();
}

fn fail<T>(reason: &str) -> R<T> {
    let short: String = reason.chars().take(120).collect();
    Err(error(&if short.starts_with("briq:") { short } else { format!("briq: {short}") }))
}

/// Convolver block in frames: the Live tab's setting, else the preset's.
pub fn wanted_latency(stage: Option<&J>) -> i64 {
    let parse = |v: J| js_string(&v.0).parse::<f64>().ok().map(|v| v as i64).filter(|v| LATENCIES.contains(v));
    parse(live::prefs().get("irLatency")).or_else(|| stage.and_then(|v| parse(v.clone()))).unwrap_or(1024)
}

/// Release cached briq WASM bytes/module immediately when the tab is hidden.
pub fn on_hidden() {
    DROP.set(None);
    BYTES.set(None);
    MODULE.set(None);
}

/// The core's bytes; dropped after a while, the next node has them from the cache.
async fn wasm() -> R {
    let held = BYTES.with_borrow(Clone::clone);
    let bytes = match held {
        Some(bytes) => bytes,
        None => cores::fetch_bytes("vendor/briq/briq-simd.wasm").await?,
    };
    BYTES.set(Some(bytes.clone()));
    DROP.set(Some(gloo_timers::callback::Timeout::new(5_000, || {
        BYTES.set(None);
        MODULE.set(None);
    })));
    Ok(bytes)
}

/// Compiled core module for offline rendering; shares the 5 s cache lifetime with `BYTES`.
async fn wasm_module() -> R {
    if let Some(module) = MODULE.with_borrow(Clone::clone) {
        DROP.set(Some(gloo_timers::callback::Timeout::new(5_000, || {
            BYTES.set(None);
            MODULE.set(None);
        })));
        return Ok(module);
    }
    let bytes = wasm().await?;
    let module = win().get("WebAssembly").ask("compile", args![bytes]).await?;
    MODULE.set(Some(module.clone()));
    Ok(module)
}

/// Load the worklet processors into the context, once.
pub async fn add_worklet(ctx: &J) -> R<()> {
    let worklet = ctx.get("audioWorklet");
    if !worklet.truthy() {
        return fail("AudioWorklet/secure context unavailable");
    }
    let key: &js_sys::Object = worklet.0.unchecked_ref();
    let known = J(MODULES.with(|m| m.get(key)));
    let pending = if known.truthy() { known } else {
        let pending = worklet.try_call("addModule", args![cores::versioned("js/worklet.js")])?;
        MODULES.with(|m| m.set(key, &pending.0));
        pending
    };
    pending.wait().await?;
    Ok(())
}

fn num(v: Option<&Value>, default: f64) -> f64 {
    let n = match v {
        Some(Value::Number(n)) => n.as_f64().unwrap_or(0.0),
        Some(Value::String(s)) => s.trim().parse().unwrap_or(0.0),
        Some(Value::Bool(b)) => *b as u8 as f64,
        _ => 0.0,
    };
    if n == 0.0 || n.is_nan() { default } else { n }
}

/// The value, or the default only if there is none.
fn given(v: Option<&Value>, default: f64) -> f64 {
    if matches!(v, None | Some(Value::Null)) { default } else { num(v, 0.0) }
}

fn truthy(v: Option<&Value>) -> bool {
    match v {
        None | Some(Value::Null) => false,
        Some(Value::Bool(b)) => *b,
        Some(Value::Number(n)) => n.as_f64() != Some(0.0),
        Some(Value::String(s)) => !s.is_empty(),
        Some(_) => true,
    }
}

fn filter_name(kind: &str) -> &str {
    match kind {
        "ls" => "lowShelf",
        "hs" => "highShelf",
        "lp" => "lowPass",
        "hp" => "highPass",
        "bp" => "bandPass",
        "nt" | "no" | "notch" => "notch",
        "ap" => "allPass",
        _ => "peaking",
    }
}

#[derive(Default)]
struct Bands([Vec<Value>; 5]);

impl Bands {
    fn push(&mut self, f: f64, gain: f64, q: f64, kind: &str, on: bool) {
        for (list, v) in self.0.iter_mut().zip([json!(f), json!(gain), json!(q), json!(filter_name(kind)), json!(on)]) {
            list.push(v);
        }
    }

    fn stage(mut self, id: String, channel: &str, master: f64) -> Value {
        while self.0[0].len() < 15 {
            self.push(1000.0, 0.0, 1.0, "pk", false);
        }
        let [frequencies, gains, q, types, on] = self.0;
        json!({ "id": id, "type": "FifteenBandPEQ", "channel": channel, "parameters": {
            "frequencies": frequencies, "gains": gains, "qValues": q, "filterTypes": types, "enabledBands": on, "masterGain": master,
        } })
    }
}

/// The Equalizer APO overlay, at the end of the chain. Filters without any gain
/// are left out, except those that need none.
fn append_apo(chain: &mut Vec<Value>, apo: &Value) {
    if !truthy(apo.get("enabled")) {
        return;
    }
    let mut n = 0;
    let mut id = || {
        n += 1;
        format!("apo{}", n - 1)
    };
    let preamp = num(apo.get("preampDb"), 0.0);
    if preamp.abs() > 1e-5 {
        chain.push(json!({ "id": id(), "type": "Volume", "channel": "all", "parameters": { "volume": preamp } }));
    }
    let kind = |f: &Value| f["type"].as_str().filter(|t| !t.is_empty()).unwrap_or("pk").to_lowercase();
    let active: Vec<&Value> = apo["filters"].as_array().into_iter().flatten()
        .filter(|f| truthy(f.get("enabled")))
        .filter(|f| app_core::parsers::is_non_gain_type(&kind(f)) || num(f.get("gainDb"), 0.0).abs() >= 1e-5)
        .collect();
    for channel in ["all", "left", "right"] {
        let list: Vec<&&Value> = active.iter().filter(|f| channel == match f["channel"].as_str() { Some("L") => "left", Some("R") => "right", _ => "all" }).collect();
        for part in list.chunks(15) {
            let mut bands = Bands::default();
            for f in part {
                bands.push(num(f.get("f0"), 1000.0).max(1.0), num(f.get("gainDb"), 0.0), num(f.get("q"), 1.0), &kind(f), true);
            }
            chain.push(bands.stage(id(), channel, 0.0));
        }
    }
}

pub struct Chain {
    pub stages: Vec<Value>,
    pub has_ir: bool,
}

/// The preset as a briq chain; `None` if it has a stage briq cannot play. Meters
/// are left out. Without a preset the chain is empty, and a BRIR is still applied.
pub fn chain(preset: &J, has_brir: bool) -> Option<Chain> {
    let mut stages = Vec::new();
    let (mut section_on, mut has_ir, mut any_ir_stage) = (true, false, false);
    let ir = brir::ir_stage(preset);
    let value = preset.value();
    for (i, stage) in value["pipeline"].as_array().into_iter().flatten().enumerate() {
        let name = stage["name"].as_str().unwrap_or("");
        any_ir_stage |= name == "IR Reverb";
        if name == "Section" {
            section_on = stage.get("enabled") != Some(&Value::Bool(false));
            continue;
        }
        if !truthy(stage.get("enabled")) || !section_on || matches!(name, "Level Meter" | "Spectrum Analyzer") {
            continue;
        }
        let p = |key: &str| stage["parameters"].get(key);
        let channel = match stage["channel"].as_str() { Some("L") => "left", Some("R") => "right", _ => "all" };
        let id = format!("s{i}");
        let (kind, parameters) = match name {
            "Volume" => ("Volume", json!({ "volume": num(p("vl"), 0.0) })),
            "IR Reverb" => {
                let Some(ir) = ir.as_ref().filter(|_| has_brir) else { continue };
                let mode = if ["automatic", "mono", "independent", "trueStereo", "matrix"].contains(&ir.cm.as_str()) { ir.cm.as_str() } else { "automatic" };
                has_ir = true;
                stages.push(ir_stage(id, channel, mode, wanted_latency(Some(&ir.lt)), ir.dw, ir.de, ir.dl, ir.pd));
                continue;
            }
            "Tilt EQ" => ("TiltEQ", json!({ "pivotFrequency": num(p("f0"), 1000.0).max(1.0), "slope": num(p("sl"), 0.0) })),
            "Stereo Blend" => ("StereoBlend", json!({ "stereo": given(p("stereo"), 1.0) * 100.0 })),
            "Crossfeed Filter" => ("CrossfeedFilter", json!({ "level": given(p("lv"), -7.8), "delay": given(p("dl"), 0.3), "lowPassFrequency": given(p("lf"), 634.0) })),
            "Stereo Balance" => ("StereoBalance", json!({ "balance": num(p("bl"), 0.0) })),
            "15Band PEQ" | "PEQ" => {
                let mut bands = Bands::default();
                for b in 0..15 {
                    let q = |key: &str| p(&format!("{key}{b}"));
                    let kind = q("t").and_then(Value::as_str).unwrap_or("pk").to_lowercase();
                    bands.push(num(q("f"), 1000.0), num(q("g"), 0.0), num(q("q"), 1.0), &kind, truthy(q("e")));
                }
                stages.push(bands.stage(id, channel, num(p("mg"), 0.0)));
                continue;
            }
            _ => return None,
        };
        stages.push(json!({ "id": id, "type": kind, "channel": channel, "parameters": parameters }));
    }
    // A stage that is off keeps the BRIR out; without any stage it is applied.
    if has_brir && !any_ir_stage {
        let wet = (state().f64_or("dwPercent", 100.0) / 100.0).clamp(0.0, 1.0);
        let db = |x: f64| if x > 1e-6 { 20.0 * x.log10() } else { -96.0 };
        stages.push(ir_stage("implicit-brir".into(), "all", "automatic", wanted_latency(None), db(wet), 1.0 - wet > 1e-6, db(1.0 - wet), 0.0));
        has_ir = true;
    }
    append_apo(&mut stages, &state().get("apoOverlay").value());
    Some(Chain { stages, has_ir })
}

#[allow(clippy::too_many_arguments)]
fn ir_stage(id: String, channel: &str, mode: &str, latency: i64, wet: f64, dry_on: bool, dry: f64, pre_delay: f64) -> Value {
    json!({ "id": id, "type": "IRReverb", "channel": channel, "assets": { "impulseResponse": "app-brir" }, "parameters": {
        "channelMode": mode, "latency": latency, "convolutionRate": "full", // the IR is at the context's rate
        "wetLevel": wet, "dryEnabled": dry_on, "dryLevel": dry, "preDelay": pre_delay,
    } })
}

/// A BRIR that is not the state's: the blind test's.
#[derive(Clone)]
pub struct Source {
    pub channels: J,
    pub fs: f64,
    pub preset: J,
    pub id: String,
}

impl Source {
    fn read(v: &J) -> Option<Source> {
        v.get("channels").truthy().then(|| Source { channels: v.get("channels"), fs: v.f64("srcFs"), preset: v.get("presetObj"), id: v.str("cacheId") })
    }
}

fn raw_id(channels: &J) -> f64 {
    thread_local!(static NEXT: Cell<f64> = const { Cell::new(1.0) });
    RAW_IDS.with(|ids| {
        let key: &js_sys::Object = channels.0.unchecked_ref();
        ids.get(key).as_f64().unwrap_or_else(|| {
            let id = NEXT.replace(NEXT.get() + 1.0);
            ids.set(key, &id.into());
            id
        })
    })
}

/// `{channels: [LL, LR, RL, RR], frames}`: prepared, windowed, without a silent
/// end, at the context's rate. The same settings give the same object.
pub async fn impulse_response(rate: f64, source: Option<&Source>) -> R {
    let s = state();
    let raw = source.map_or_else(|| s.get("brirRawChannels"), |s| s.channels.clone());
    if !raw.truthy() {
        IRS.set(Vec::new());
        return Ok(NULL);
    }
    let preset = source.map(|s| s.preset.clone()).filter(J::truthy).unwrap_or_else(|| s.get("preset"));
    let shape = brir::ir_stage(&preset).map_or_else(Default::default, |s| s.shape);
    let fs = source.map(|s| s.fs).filter(|f| *f > 0.0).unwrap_or_else(sample_rate);
    let (order, window) = (s.str("channelOrder"), s.str("brirTimeWindow"));
    let settings = brir::settings_now(rate);
    let key = format!("{}|{}|{fs}|{rate}|{order}|{window}|{shape:?}", source.map_or("", |s| &s.id), raw_id(&raw));
    let hit = IRS.with_borrow_mut(|irs| {
        let i = irs.iter().position(|(k, _)| *k == key)?;
        let entry = irs.remove(i);
        irs.push(entry.clone());
        Some(entry.1)
    });
    if let Some(hit) = hit {
        return Ok(hit);
    }
    if let Some(known) = brir::held_impulse(rate).filter(|_| source.is_none()) {
        IRS.set(vec![(key, known.clone())]);
        return Ok(known);
    }
    cores::init_ash().await;
    let prepared = brir::prepare(&brir::mapped(&raw, &order), fs, shape)?.channels;
    let (mode, cut) = match window.as_str() { "20ms" => (1, 0.020), "50ms" => (2, 0.050), _ => (0, f64::INFINITY) };
    let channels: Vec<Vec<f32>> = prepared.iter().map(|c| {
        let input = c.to_vec();
        if mode == 0 {
            return input;
        }
        let mut out = vec![0.0; input.len()];
        ash_core::analyzer::apply_auditory_window(&input, fs, mode, &mut out);
        out
    }).collect();
    let full = channels.first().map_or(0, Vec::len);
    let audible = channels.iter().map(|c| super::simd::length_above(c, 2f32.powi(-20))).max().unwrap_or(0);
    let cut = round(cut * fs);
    let mut len = full;
    if audible > 0 {
        let short = (audible as f64).min(cut) as usize;
        if (short as f64) < full as f64 * 0.9 || cut < full as f64 {
            len = short;
        }
    }
    let mut out: Vec<J> = channels.iter().map(|c| Float32Array::from(&c[..len.min(c.len())]).into()).collect();
    if (fs - rate).abs() >= 1.0 {
        for c in &mut out {
            *c = resample(c, fs, rate).await?;
        }
    }
    let frames = out.first().map_or(0, J::len) as u32;
    let result = obj! { "channels" => out.into_iter().collect::<J>(), "frames" => frames };
    IRS.with_borrow_mut(|irs| {
        if source.is_none() {
            irs.clear();
        } else if irs.len() >= 4 {
            irs.remove(0);
        }
        irs.push((key, result.clone()));
    });
    if source.is_none() && js_sys::Object::is(&raw.0, &s.get("brirRawChannels").0) && settings == brir::settings_now(rate) {
        brir::hold_impulse(rate, &result);
    }
    Ok(result)
}

/// With the browser's own resampler.
async fn resample(channel: &J, from: f64, to: f64) -> R {
    let frames = ((channel.len() as f64 * to) / from).ceil().max(1.0);
    let ctx = win().get("OfflineAudioContext").construct(args![1, frames, to])?;
    let buffer = ctx.try_call("createBuffer", args![1, channel.len() as u32, from])?;
    buffer.call("getChannelData", args![0]).call("set", args![channel]);
    let node = ctx.try_call("createBufferSource", &[])?;
    node.set("buffer", buffer);
    node.call("connect", args![ctx.get("destination")]);
    node.call("start", args![0]);
    Ok(ctx.ask("startRendering", &[]).await?.call("getChannelData", args![0]))
}

struct Program {
    stages: Vec<Value>,
    compiled: Compiled,
}

/// A worklet node running a chain.
pub struct Node {
    pub js: J,
    pub latency: f64,
    sizes: (f64, i32, i32), // sample rate, channels and frames of the impulse response
    program: RefCell<Option<Program>>, // None once closed
    waiting: Rc<RefCell<HashMap<u32, oneshot::Sender<f64>>>>,
    next: Cell<u32>,
}

fn compile(stages: &[Value], (rate, channels, frames): (f64, i32, i32)) -> Option<Compiled> {
    compile_program(json!({ "version": 1, "chain": stages }).to_string().as_bytes(), rate, channels, frames, -1)
}

/// What a running node cannot take over.
fn needs_rebuild(a: &Value, b: &Value) -> bool {
    ["id", "type", "channel", "assets"].iter().any(|k| a[k] != b[k])
        || (a["type"] == "IRReverb" && ["channelMode", "latency", "convolutionRate"].iter().any(|k| a["parameters"][k] != b["parameters"][k]))
}

impl Node {
    async fn new(ctx: &J, stages: Vec<Value>, ir: &J) -> R<Rc<Node>> {
        let bytes = wasm().await?;
        add_worklet(ctx).await?;
        let channels = ir.get("channels");
        let sizes = (ctx.f64("sampleRate"), channels.len() as i32, ir.f64_or("frames", 0.0) as i32);
        let Some(compiled) = compile(&stages, sizes) else { return fail("program compile failed") };
        let js = win().get("AudioWorkletNode").construct(args![ctx, "briq-processor", obj! {
            "numberOfInputs" => 1, "numberOfOutputs" => 1, "outputChannelCount" => crate::arr![2],
            "channelCount" => 2, "channelCountMode" => "explicit", "channelInterpretation" => "discrete",
        }])?;
        let (ready, wait) = oneshot::channel::<Result<f64, String>>();
        let ready = Cell::new(Some(ready));
        let waiting: Rc<RefCell<HashMap<u32, oneshot::Sender<f64>>>> = Rc::default();
        let acks = waiting.clone();
        js.get("port").set("onmessage", function(move |[e, ..]| {
            let msg = e.get("data");
            let answer = |r| if let Some(tx) = ready.take() { let _ = tx.send(r); };
            match msg.str("type").as_str() {
                "ready" => answer(Ok(msg.f64_or("latencySamples", 0.0).max(0.0))),
                "initError" => answer(Err(msg.str("message"))),
                "patched" => if let Some(tx) = acks.borrow_mut().remove(&(msg.f64("reqId") as u32)) {
                    let _ = tx.send(msg.f64("status"));
                },
                _ => {}
            }
            DONE
        }));
        let flat = if channels.len() == 0 { None } else {
            let all = Float32Array::new_with_length((sizes.1 * sizes.2) as u32);
            for (i, c) in channels.iter().enumerate() {
                all.set(&c.0, i as u32 * sizes.2 as u32);
            }
            Some(all)
        };
        // Real-time contexts call with whole quanta: the convolver runs in step with
        // them and adds no latency. Offline renders keep the preset's.
        let quantum = if ctx.is_a("AudioContext") { ctx.f64_or("renderQuantumSize", 128.0) } else { 0.0 };
        js.get("port").try_call("postMessage", args![obj! {
            "type" => "init", "relaxedSimd" => cores::has_relaxed_simd(), "hostBlock" => quantum, "offlineFrames" => 0.0, "wasmBytes" => bytes,
            "program" => js_sys::Uint8Array::from(compiled.bytes.as_slice()),
            "ir" => flat.as_ref().map_or(NULL, |f| f.clone().into()),
        }, flat.iter().map(|f| J::from(f.buffer())).collect::<J>()])?;
        let latency = match select(wait, Box::pin(sleep(10_000))).await {
            Either::Left((Ok(Ok(latency)), _)) => latency,
            Either::Left((Ok(Err(e)), _)) => return fail(&e),
            _ => return fail("processor init timeout"),
        };
        Ok(Rc::new(Node { js, latency, sizes, program: RefCell::new(Some(Program { stages, compiled })), waiting, next: Cell::new(0) }))
    }

    /// Whether the node can go on with these stages, by new parameters alone.
    fn takes(&self, stages: &[Value]) -> bool {
        self.program.borrow().as_ref().is_some_and(|p| p.stages.len() == stages.len() && !p.stages.iter().zip(stages).any(|(a, b)| needs_rebuild(a, b)))
    }

    /// Send the parameters that differ.
    async fn update(&self, stages: Vec<Value>) -> R<()> {
        let mut answers = Vec::new();
        {
            let mut program = self.program.borrow_mut();
            let Some(old) = program.as_mut() else { return fail("node closed") };
            if old.stages == stages {
                return Ok(());
            }
            let Some(new) = compile(&stages, self.sizes) else { return fail("recompile failed") };
            if new.ops.len() != old.compiled.ops.len() || new.ops.iter().zip(&old.compiled.ops).any(|(a, b)| a[0] != b[0] || a[3] != b[3]) {
                return fail("op layout changed");
            }
            for (i, (a, b)) in old.compiled.ops.iter().zip(&new.ops).enumerate() {
                let part = |c: &Compiled, op: &[u32; 4]| c.params[op[2] as usize..(op[2] + op[3]) as usize].to_vec();
                let values = part(&new, b);
                // By bits: a dry signal that is off is NaN.
                if values.iter().zip(&part(&old.compiled, a)).all(|(x, y)| x.to_bits() == y.to_bits()) {
                    continue;
                }
                self.next.set(self.next.get() + 1);
                let (tx, rx) = oneshot::channel();
                self.waiting.borrow_mut().insert(self.next.get(), tx);
                self.js.get("port").try_call("postMessage", args![obj! {
                    "type" => "patch", "op" => i as u32, "values" => js_sys::Float64Array::from(values.as_slice()), "reqId" => self.next.get(),
                }])?;
                answers.push((self.next.get(), rx));
            }
            *old = Program { stages, compiled: new };
        }
        for (id, answer) in answers {
            // An offline context answers only while rendering.
            match select(answer, Box::pin(sleep(250))).await {
                Either::Left((Ok(status), _)) if status != 0.0 => return fail(&format!("patch failed ({status})")),
                _ => self.waiting.borrow_mut().remove(&id),
            };
        }
        Ok(())
    }

    async fn set_param(&self, id: &str, name: &str, value: Value) -> R<()> {
        let mut stages = self.program.borrow().as_ref().map(|p| p.stages.clone()).unwrap_or_default();
        let Some(stage) = stages.iter_mut().find(|s| s["id"] == id) else { return fail(&format!("unknown effect id: {id}")) };
        stage["parameters"][name] = value;
        self.update(stages).await
    }

    pub fn close(&self) {
        if self.program.take().is_some() {
            let port = self.js.get("port");
            port.call("postMessage", args![obj! { "type" => "close" }]);
            port.set("onmessage", NULL);
            self.js.call("disconnect", &[]);
        }
    }
}

/// A node with its gains, as the engine crossfades it in and out.
pub struct Branch {
    pub node: Rc<Node>,
    pub input: J,
    pub output: J,
    pub nodes: Vec<J>,
    pub summary: String,
    ir: J,
    raw: J,
    ctx: J,
    /// The same for the console and the tests.
    pub js: J,
}

impl Branch {
    pub fn dispose(&self) {
        self.node.close();
        for n in &self.nodes {
            n.call("disconnect", &[]);
        }
    }

    /// Take over the state's preset if only parameters changed.
    pub async fn patch(&self, ctx: &J, with_brir: bool) -> bool {
        let s = state();
        // Not the blind test's (with its gain), nor after a failed rebuild.
        if self.ctx != *ctx || self.nodes.len() > 2 || engine().at("engineInfo.kind").text() == "error" {
            return false;
        }
        if with_brir && self.raw != s.get("brirRawChannels") {
            return false;
        }
        let Some(chain) = chain(&s.get("preset"), with_brir && s.bool("brirLoaded")) else { return false };
        if !self.node.takes(&chain.stages) {
            return false;
        }
        // The same object unless a setting that shapes it changed.
        let ir = if chain.has_ir { impulse_response(ctx.f64("sampleRate"), None).await } else { Ok(NULL) };
        ir.is_ok_and(|ir| ir == self.ir) && self.node.update(chain.stages).await.is_ok()
    }
}

#[derive(Clone, Default)]
pub struct Options {
    pub bypass_brir: bool,
    pub match_gain_db: f64,
}

pub async fn build(ctx: &J, preset: Option<J>, source: Option<Source>, options: Options) -> R<Branch> {
    let s = state();
    let raw = source.as_ref().map_or_else(|| s.get("brirRawChannels"), |s| s.channels.clone());
    let has_brir = !options.bypass_brir && (source.is_some() || s.bool("brirLoaded"));
    let Some(chain) = chain(&preset.unwrap_or_else(|| s.get("preset")), has_brir) else { return fail("unsupported preset stage") };
    let rate = ctx.f64("sampleRate");
    let effects = chain.stages.len() as u32;
    let make = async {
        let ir = if chain.has_ir { impulse_response(rate, source.as_ref()).await? } else { NULL };
        R::Ok((Node::new(ctx, chain.stages, &ir).await?, ir))
    };
    let (node, ir) = match make.await {
        Ok(made) => made,
        Err(e) => return fail(&message(&e)),
    };
    let gain = |value: f64| {
        let g = ctx.call("createGain", &[]);
        g.get("gain").set("value", value);
        g
    };
    let output = gain(0.0);
    let mut nodes = vec![node.js.clone()];
    let mut summary = format!("Live DSP [briq WASM]: {effects} effects");
    if options.match_gain_db.abs() > 1e-4 {
        // Its own node: the output's gain is the crossfade.
        nodes.push(gain(10f64.powf(options.match_gain_db / 20.0)));
        summary += &format!(" · LUFS {}dB", signed(options.match_gain_db, 2));
    }
    nodes.push(output.clone());
    for pair in nodes.windows(2) {
        pair[0].call("connect", args![&pair[1]]);
    }
    if !options.bypass_brir {
        engine().set("engineInfo", obj! {
            "kind" => "worklet", "version" => "briq 1.0.0", "variant" => "SIMD",
            "latencySamples" => node.latency, "latencyMs" => node.latency * 1000.0 / rate,
            "effects" => effects, "irFrames" => ir.f64_or("frames", 0.0),
        });
    }
    // Weak: the JS node owning the Rust one, which owns it, would never be collected.
    let set = Rc::downgrade(&node);
    node.js.set("setParam", function(move |[id, name, value, ..]| {
        let node = set.upgrade();
        Ok(wasm_bindgen_futures::future_to_promise(async move {
            let Some(node) = node else { return fail("node closed") };
            node.set_param(&id.text(), &name.text(), value.value()).await?;
            DONE
        }).into())
    }));
    let closing = Rc::downgrade(&node);
    node.js.set("close", function(move |_| {
        if let Some(node) = closing.upgrade() {
            node.close();
        }
        DONE
    }));
    let (closing, chained) = (node.clone(), nodes.clone());
    let js = obj! {
        "input" => &node.js, "output" => &output, "nodes" => nodes.iter().cloned().collect::<J>(), "workletNode" => &node.js,
        "irInfo" => &ir, "summaryText" => summary.as_str(),
        "dispose" => function(move |_| {
            closing.close();
            for n in &chained {
                n.call("disconnect", &[]);
            }
            DONE
        }),
    };
    Ok(Branch { input: node.js.clone(), node, output, nodes, summary, ir, raw, ctx: ctx.clone(), js })
}

/// The output limiter: the same as a DynamicsCompressorNode with these settings.
pub async fn limiter(ctx: &J) -> R<Rc<Node>> {
    let parameters = json!({ "threshold": -0.5, "ratio": 20, "attack": 0.001, "release": 0.06 });
    let node = Node::new(ctx, vec![json!({ "id": "limiter", "type": "Limiter", "parameters": parameters })], &NULL).await?;
    // One channel is for both sides.
    node.js.set("channelInterpretation", "speakers");
    Ok(node)
}

/// Render a decoded track through the chain directly in a temporary briq WASM instance,
/// aligned to the track. Avoids `OfflineAudioContext` + `AudioWorkletNode`, whose
/// `AudioWorkletMessagingProxy` Blink permanently anchors in C++ Persistent roots.
pub async fn render_offline(track: &J, preset: Option<J>, source: Option<Source>) -> R {
    let s = state();
    let (rate, len) = (track.f64("sampleRate"), track.f64("length"));
    let has_brir = source.is_some() || s.bool("brirLoaded");
    let Some(chain) = chain(&preset.unwrap_or_else(|| s.get("preset")), has_brir) else { return fail("unsupported preset stage") };
    let ir = if chain.has_ir { impulse_response(rate, source.as_ref()).await? } else { NULL };
    let channels = ir.get("channels");
    let sizes = (rate, channels.len() as i32, ir.f64_or("frames", 0.0) as i32);
    let Some(compiled) = compile(&chain.stages, sizes) else { return fail("program compile failed") };

    let module = wasm_module().await?;
    let ex = win().get("WebAssembly").get("Instance").construct(args![&module, J::object()])?.get("exports");
    if ex.call("abi_version", &[]).num() != 1.0 {
        return fail("briq ABI version mismatch (want 1)");
    }
    if ex.get("set_relaxed_simd").is_fn() {
        ex.call("set_relaxed_simd", args![cores::has_relaxed_simd() as u32]);
    }
    ex.call("set_host_block", args![0u32]);
    if channels.len() > 0 && sizes.1 > 0 && sizes.2 > 0 {
        let ir_samples = (sizes.1 * sizes.2) as u32;
        let ptr = ex.call("ir_reserve", args![ir_samples]).num() as u32;
        if ptr == 0 {
            return fail("briq IR staging allocation failed");
        }
        let dst = Float32Array::new_with_byte_offset_and_length(&ex.at("memory.buffer").0, ptr, ir_samples);
        for (i, c) in channels.iter().enumerate() {
            dst.set(&c.0, i as u32 * sizes.2 as u32);
        }
    }
    let prog_ptr = ex.call("program_ptr", &[]).num() as u32;
    js_sys::Uint8Array::new(&ex.at("memory.buffer").0).set(&js_sys::Uint8Array::from(compiled.bytes.as_slice()), prog_ptr);
    let status = ex.call("load_program", args![compiled.bytes.len() as u32]).num();
    if status != 0.0 {
        return fail(&format!("briq load_program failed ({status})"));
    }

    let latency = ex.call("latency_samples", &[]).num().max(0.0) as usize;
    let stride = (ex.call("max_frames", &[]).num() as usize).max(128);
    let in_ptr = ex.call("staging_in_ptr", &[]).num() as u32;
    let in_words = (in_ptr >> 2) as usize;

    let len_u = len as usize;
    let out = win().get("AudioBuffer").construct(args![obj! { "numberOfChannels" => 2u32, "length" => len_u as u32, "sampleRate" => rate }])?;
    let Some(src_l) = track.call("getChannelData", args![0]).to::<Float32Array>() else { return fail("source buffer missing channel 0") };
    let r_idx = if track.f64("numberOfChannels") > 1.0 { 1 } else { 0 };
    let Some(src_r) = track.call("getChannelData", args![r_idx]).to::<Float32Array>() else { return fail("source buffer missing channel 1") };
    let Some(out_l) = out.call("getChannelData", args![0]).to::<Float32Array>() else { return fail("output buffer missing channel 0") };
    let Some(out_r) = out.call("getChannelData", args![1]).to::<Float32Array>() else { return fail("output buffer missing channel 1") };

    let total = len_u + latency;
    let mut mem_buf = ex.at("memory.buffer");
    let mut mem = Float32Array::new(&mem_buf.0);
    let (mut off, mut blk) = (0usize, 0usize);
    while off < total {
        let n = stride.min(total - off);
        let cur_buf = ex.at("memory.buffer");
        if cur_buf != mem_buf {
            mem_buf = cur_buf;
            mem = Float32Array::new(&mem_buf.0);
        }
        let avail = len_u.saturating_sub(off).min(n);
        for (c, src) in [(0usize, &src_l), (1usize, &src_r)] {
            let dst_base = (in_words + c * stride) as u32;
            if avail > 0 {
                mem.set(&src.subarray(off as u32, (off + avail) as u32), dst_base);
            }
            if avail < n {
                mem.fill(0.0, dst_base + avail as u32, dst_base + n as u32);
            }
        }
        ex.call("process", args![in_ptr, in_ptr, n as u32]);
        let start = off.max(latency);
        let end = (off + n).min(latency + len_u);
        if end > start {
            let src_off = start - off;
            let dst_off = (start - latency) as u32;
            let count = end - start;
            out_l.set(&mem.subarray((in_words + src_off) as u32, (in_words + src_off + count) as u32), dst_off);
            out_r.set(&mem.subarray((in_words + stride + src_off) as u32, (in_words + stride + src_off + count) as u32), dst_off);
        }
        off += n;
        blk += 1;
        if blk % 64 == 0 {
            sleep(0).await;
        }
    }
    ex.call("load_program", args![0u32]);
    Ok(out)
}

pub fn init() {
    expose_async("tryBuildWorkletBranch", |[ctx, preset, source, opts, ..]| async move {
        let options = Options { bypass_brir: opts.bool("bypassBrir"), match_gain_db: opts.f64_or("matchGainDb", 0.0) };
        Ok(build(&ctx, preset.opt(), Source::read(&source), options).await?.js.into())
    });
    expose_async("renderBriqOffline", |[track, preset, brir, ..]| async move {
        let source = brir.get("channels").truthy().then(|| Source {
            channels: brir.get("channels"), fs: brir.f64("fs"), preset: preset.clone(), id: format!("mushra:{}", brir.str("id")),
        });
        Ok(render_offline(&track, preset.opt(), source).await?.into())
    });
    expose_async("briqLimiter", |[ctx, ..]| async move { Ok(limiter(&ctx).await?.js.clone().into()) });
    expose_async("buildBriqIr", |[rate, source, ..]| async move {
        Ok(impulse_response(rate.num(), Source::read(&source).as_ref()).await?.into())
    });
    expose("pipelineToBriqChain", |[preset, brir, ..]| Ok(match chain(&preset, brir.truthy()) {
        Some(c) => obj! { "doc" => from_value(&json!({ "version": 1, "chain": c.stages })), "hasIr" => c.has_ir },
        None => NULL,
    }.into()));
}
