//! Auto EQ and simplification of the "Main Corrections" section.

use app_core::corrections::{collect_consolidation_bands, consolidated_write_plan, find_main_corrections_range, partition_slots, sort_bands_by_freq, stereo_peq_indices};
use ash_core::analyzer::{design_biquad_rbj, eval_biquad_grid_db_trig, fit_optimize, fit_refit, FitEval};
use serde_json::{json, Value};

use super::{calc, files, pipeline, state::{grid, sample_rate, target, GRID_SIZE}};
use crate::{args, js::*};

#[derive(Clone, Copy, PartialEq)]
struct Band {
    kind: i32, // 0 peak, 1 low shelf, 2 high shelf (as in design_biquad_rbj)
    f: f64,
    g: f64,
    q: f64,
}

impl Band {
    fn read(v: &Value) -> Band {
        let num = |k: &str| v[k].as_f64().unwrap_or(0.0);
        let kind = match v["t"].as_str() { Some("ls") => 1, Some("hs") => 2, _ => 0 };
        Band { kind, f: num("f"), g: num("g"), q: num("q") }
    }

    fn kind_name(&self) -> &'static str {
        ["pk", "ls", "hs"][self.kind as usize]
    }

    fn value(&self) -> Value {
        json!({ "t": self.kind_name(), "f": self.f, "g": self.g, "q": self.q })
    }
}

/// `[f, g, q, type] * n`, as the fitting kernels take them.
fn flat(bands: &[Band]) -> Vec<f64> {
    bands.iter().flat_map(|b| [b.f, b.g, b.q, b.kind as f64]).collect()
}

fn read_back(bands: &mut [Band], flat: &[f64]) {
    for (b, v) in bands.iter_mut().zip(flat.chunks_exact(4)) {
        (b.f, b.g, b.q) = (v[0], v[1], v[2]);
    }
}

fn values(pipeline: &J) -> Vec<Value> {
    match pipeline.value() {
        Value::Array(v) => v,
        _ => vec![],
    }
}

fn index(v: &Value) -> usize {
    v.as_u64().unwrap_or(0) as usize
}

fn slot_param(pipeline: &J, slot: &Value, key: &str, value: impl Into<wasm_bindgen::JsValue>) {
    pipeline.idx(index(&slot["stageIdx"])).get("parameters").set(&format!("{key}{}", slot["bandIdx"]), value);
}

fn round_to(x: f64, steps: f64) -> f64 {
    round(x * steps) / steps
}

fn round_freq(f: f64) -> f64 {
    if f < 100.0 { round_to(f, 2.0) } else { round(f) }
}

/// Fit the section's broad filters to the speaker target plus `bias` (dB at Hz).
/// Narrow, high-frequency and non-gain filters stay as they are.
pub fn auto_eq(bias: Option<&dyn Fn(f64) -> f64>, silent: bool) {
    let pipe = pipeline::ensure();
    let range = find_main_corrections_range(&values(&pipe));
    let (start, end) = if range.is_null() {
        pipe.push(from_value(&json!({ "name": "Section", "enabled": true, "parameters": { "cm": "Main Corrections" } })));
        (pipe.len(), pipe.len())
    } else {
        pipe.idx(index(&range["sectionIdx"])).set("enabled", true);
        (index(&range["startIdx"]), index(&range["endIdx"]))
    };
    let mut blocks = stereo_peq_indices(&values(&pipe), start, end);
    for &i in &blocks {
        let stage = pipe.idx(i);
        pipeline::normalize_peq(&stage);
        stage.set("enabled", true);
    }
    if blocks.is_empty() {
        pipe.call("splice", args![end as u32, 0, pipeline::new_peq()]);
        blocks.push(end);
    }

    let slots = partition_slots(&values(&pipe), &blocks);
    let list = |key: &str| slots[key].as_array().cloned().unwrap_or_default();
    let (mutable, free) = (list("mutableSlots"), list("freeSlots"));
    let mut bands: Vec<Band> = list("broadBands").iter().map(Band::read).collect();
    // Off while the rest is measured.
    for slot in &mutable {
        slot_param(&pipe, slot, "e", false);
    }
    calc::recalculate(false);
    let computed = state().get("computed");
    if !computed.truthy() {
        return;
    }

    let mut sub: Vec<usize> = (0..GRID_SIZE).step_by(8).collect();
    if sub.last() != Some(&(GRID_SIZE - 1)) {
        sub.push(GRID_SIZE - 1);
    }
    let [left, right, wanted] = ["finalL", "finalR", "targetCurve"].map(|k| computed.get(k).f64s());
    let freqs: Vec<f64> = sub.iter().map(|&i| grid()[i]).collect();
    let locked: Vec<f64> = sub.iter().map(|&i| 0.5 * (left[i] + right[i])).collect();
    let goal: Vec<f64> = sub.iter().map(|&i| wanted[i] + bias.map_or(0.0, |b| b(grid()[i]))).collect();
    // Broad treble is only steered; above 16 kHz it hardly counts.
    let weight: Vec<f64> = freqs.iter().map(|&f| match f {
        f if f <= 4000.0 => 1.0,
        f if f <= 12000.0 => 0.65,
        f if f <= 16000.0 => 0.28,
        _ => 0.04,
    }).collect();
    let at_1k: Vec<i32> = freqs.iter().map(|f| (891.0..=1122.0).contains(f) as i32).collect();
    let n_1k = at_1k.iter().sum::<i32>() as f64;
    let anchored = state().str("anchorMode") != "raw" && n_1k > 0.0;
    let mut fit = FitEval::new(&locked, &goal, &weight, &freqs, sample_rate(), &at_1k, anchored, n_1k);

    let initial = bands.clone();
    let initial_loss = fit.eval(&flat(&initial))[0];
    let optimize = |fit: &mut FitEval, bands: &mut Vec<Band>, passes: usize| {
        let mut v = flat(bands);
        let result = fit_optimize(fit, &mut v, passes);
        read_back(bands, &v);
        result
    };
    if !bands.is_empty() {
        optimize(&mut fit, &mut bands, 5);
    }
    let most = bands.len().max(8).min(mutable.len() + free.len());
    let mut now = fit.eval(&flat(&bands)); // [loss, points out of bounds, worst, its error]
    while now[1] > 0.0 && bands.len() < most {
        let f = freqs[now[2] as usize].clamp(25.0, 10500.0);
        let kind = if f <= 95.0 { 1 } else if f >= 8500.0 { 2 } else { 0 };
        let q = if kind == 2 { 0.71 } else if f >= 3800.0 { 1.0 } else { 1.1 };
        bands.push(Band { kind, f, g: (now[3] * 0.8).clamp(-12.0, 12.0), q });
        let next = optimize(&mut fit, &mut bands, 3);
        if next[0] > now[0] * 0.97 {
            bands.pop();
            break;
        }
        now = next;
    }
    if fit.eval(&flat(&bands))[0] > initial_loss {
        bands = initial;
    }
    bands.retain(|b| b.g.abs() >= 0.25);
    for (i, slot) in mutable.iter().chain(&free).enumerate() {
        match bands.get(i) {
            Some(b) => {
                slot_param(&pipe, slot, "e", true);
                slot_param(&pipe, slot, "t", b.kind_name());
                slot_param(&pipe, slot, "f", round_freq(b.f));
                slot_param(&pipe, slot, "g", round_to(b.g, 10.0));
                slot_param(&pipe, slot, "q", round_to(b.q, 100.0).min(3.0));
            }
            None => slot_param(&pipe, slot, "e", false),
        }
    }
    if silent {
        return;
    }
    refresh();
    let count = bands.len();
    let kept = match slots["lockedCount"].as_u64() {
        Some(n) if n > 0 => format!(" ({n} narrow/HF HpTF filters preserved)"),
        _ => String::new(),
    };
    toast(&format!(
        "Auto EQ applied {count} broad filter{} → {} dB RMSE vs {}{kept}.",
        if count == 1 { "" } else { "s" }, fix(state().at("computed.targetRmseDb").num(), 2), target().label
    ), "success");
}

fn refresh() {
    files::sync_slots();
    pipeline::keep_scroll(|| {
        pipeline::render();
        pipeline::render_workbench();
    });
    calc::recalculate(false);
}

const POINTS: usize = 220;

/// Fits lists of bands to the summed response of the original ones.
struct Refit {
    fs: f64,
    trig: [Vec<f64>; 4],
    goal: Vec<f64>,
}

impl Refit {
    fn new(bands: &[Band]) -> Refit {
        let fs = sample_rate();
        let w: Vec<f64> = (0..POINTS)
            .map(|k| 2.0 * std::f64::consts::PI * 20.0 * 1000f64.powf(k as f64 / (POINTS - 1) as f64) / fs)
            .collect();
        let of = |f: fn(f64) -> f64, times: f64| w.iter().map(|w| f(times * w)).collect();
        let mut r = Refit { fs, trig: [of(f64::cos, 1.0), of(f64::sin, 1.0), of(f64::cos, 2.0), of(f64::sin, 2.0)], goal: vec![0.0; POINTS] };
        for b in bands {
            let curve = r.curve(b);
            r.goal.iter_mut().zip(curve).for_each(|(g, c)| *g += c);
        }
        r
    }

    fn curve(&self, b: &Band) -> Vec<f64> {
        let mut out = vec![0.0; POINTS];
        let [c, s, c2, s2] = &self.trig;
        eval_biquad_grid_db_trig(&design_biquad_rbj(b.kind, b.f, b.g, b.q, self.fs), c, s, c2, s2, &mut out, false);
        out
    }

    /// Adjust the bands at `only` (all if empty); returns `(rmse, largest error)`.
    fn fit(&self, bands: &mut [Band], passes: usize, only: &[i32]) -> (f64, f64) {
        let mut curves: Vec<f64> = bands.iter().flat_map(|b| self.curve(b)).collect();
        let mut v = flat(bands);
        let [c, s, c2, s2] = &self.trig;
        let [rmse, worst] = fit_refit(&mut curves, &self.goal, &mut v, only, passes, self.fs, c, s, c2, s2);
        read_back(bands, &v);
        (rmse, worst)
    }
}

fn close_enough((rmse, worst): (f64, f64)) -> bool {
    rmse <= 0.12 && worst <= 0.35
}

/// Fewer bands with the same response within `close_enough`.
fn reduce(bands: &[Band]) -> (Vec<Band>, (f64, f64)) {
    let refit = Refit::new(bands);
    let mut working = bands.to_vec();
    working.sort_by(|a, b| a.f.total_cmp(&b.f));

    // Merge neighbouring peaks.
    loop {
        let mut best: Option<(f64, Vec<Band>)> = None;
        for i in 0..working.len().saturating_sub(1) {
            let (a, b) = (working[i], working[i + 1]);
            if a.kind != 0 || b.kind != 0 || b.f / a.f > 1.45 {
                continue;
            }
            let (wa, wb) = (a.g.abs() + 0.1, b.g.abs() + 0.1);
            let merged = Band {
                kind: 0,
                f: ((wa * a.f.ln() + wb * b.f.ln()) / (wa + wb)).exp(),
                g: (a.g + b.g).clamp(-24.0, 24.0),
                q: (0.5 * (a.q + b.q) * 0.85).clamp(0.3, 20.0),
            };
            let mut list = working.clone();
            list.splice(i..i + 2, [merged]);
            let mut near = vec![i.saturating_sub(1) as i32, i as i32, (i + 1).min(list.len() - 1) as i32];
            near.dedup();
            let err = refit.fit(&mut list, 3, &near);
            if close_enough(err) && best.as_ref().is_none_or(|b| err.0 < b.0) {
                best = Some((err.0, list));
            }
        }
        match best {
            Some((_, list)) => working = list,
            None => break,
        }
    }

    // Drop bands whose effect the others can take over, the weakest first.
    while working.len() > 1 {
        let mut order: Vec<(f64, usize)> = working.iter().enumerate()
            .map(|(i, b)| (refit.curve(b).iter().map(|v| v * v).sum(), i))
            .collect();
        order.sort_by(|a, b| a.0.total_cmp(&b.0));
        let mut best: Option<(f64, Vec<Band>)> = None;
        for (_, i) in order {
            let mut list = working.clone();
            list.remove(i);
            let n = list.len() as i32;
            let i = i as i32;
            let near: Vec<i32> = [i - 1, i, i - 2, i + 1].into_iter().filter(|j| (0..n).contains(j)).collect();
            let err = refit.fit(&mut list, 3, &near);
            if close_enough(err) && best.as_ref().is_none_or(|b| err.0 < b.0) {
                best = Some((err.0, list));
                if err.0 < 0.03 {
                    break;
                }
            }
        }
        match best {
            Some((_, list)) => working = list,
            None => break,
        }
    }
    let err = refit.fit(&mut working, 4, &[]);
    (working, err)
}

fn simplify() {
    let pipe = state().at("preset.pipeline");
    let range = find_main_corrections_range(&values(&pipe));
    if range.is_null() {
        return toast("No Main Corrections section found to simplify.", "warn");
    }
    let mut blocks = stereo_peq_indices(&values(&pipe), index(&range["startIdx"]), index(&range["endIdx"]));
    for &i in &blocks {
        pipeline::normalize_peq(&pipe.idx(i));
    }
    blocks.retain(|&i| pipe.idx(i).bool("enabled"));
    if blocks.is_empty() {
        return toast("No enabled stereo 15Band PEQ blocks in Main Corrections.", "warn");
    }
    let found = collect_consolidation_bands(&values(&pipe), &blocks);
    let list = |key: &str| found[key].as_array().cloned().unwrap_or_default();
    let (gains, mut all) = (list("gainBands"), list("nonGainBands"));
    let before = gains.len() + all.len();
    if before == 0 {
        return toast("No active Main Corrections filters to simplify.", "warn");
    }
    let plural = |n: usize| if n == 1 { "" } else { "s" };
    if gains.len() <= 1 {
        all.splice(0..0, gains);
        write(&pipe, blocks, all);
        return toast(&format!("Sorted {before} filter{} by frequency (exact 0.00 dB Δ).", plural(before)), "success");
    }
    let (bands, (rmse, worst)) = reduce(&gains.iter().map(Band::read).collect::<Vec<_>>());
    all.splice(0..0, bands.iter().filter(|b| b.g.abs() >= 0.08).map(Band::value));
    let after = all.len();
    write(&pipe, blocks, all);
    toast(&format!(
        "Simplified & sorted Main Corrections: {before} → {after} filter{} | RMSE: {} dB, Max Δ: {} dB",
        plural(after), fix(rmse, 2), fix(worst, 2)
    ), "success");
}

/// Write the bands into the PEQ blocks at `blocks`, with as many blocks as needed.
fn write(pipe: &J, mut blocks: Vec<usize>, mut bands: Vec<Value>) {
    sort_bands_by_freq(&mut bands);
    let plan = consolidated_write_plan(&bands);
    let needed = index(&plan["neededBlocks"]);
    while blocks.len() < needed {
        let at = blocks[blocks.len() - 1] + 1;
        pipe.call("splice", args![at as u32, 0, pipeline::new_peq()]);
        blocks.push(at);
    }
    for (block, slots) in blocks.iter().zip(plan["blocks"].as_array().into_iter().flatten()) {
        let p = pipe.idx(*block).get("parameters");
        for (b, slot) in slots.as_array().into_iter().flatten().enumerate() {
            for (key, value) in slot.as_object().into_iter().flatten() {
                p.set(&format!("{key}{b}"), from_value(value));
            }
        }
    }
    for &block in blocks[needed..].iter().rev() {
        pipe.call("splice", args![block as u32, 1]);
    }
    refresh();
}

pub fn init() {
    id("graphAutoEqBtn").on("click", |_| auto_eq(None, false));
    id("consolidateMainEqBtn").on("click", |_| simplify());
    expose("streamlineMainCorrectionsToBounds", |[opts, ..]| {
        let bias = opts.get("targetBiasFn");
        let of = |f: f64| bias.invoke(args![f]).num();
        auto_eq(bias.is_fn().then_some(&of as &dyn Fn(f64) -> f64), opts.bool("silent"));
        DONE
    });
}
