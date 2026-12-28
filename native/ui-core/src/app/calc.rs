//! Recalculation of the graph: `analyze_chain` of ash-core, linked in, and the
//! readouts that follow from it.

use app_core::assets::TargetKind;
use js_sys::Float64Array;

use super::{engine, graph, state::{grid, sample_rate, target, GRID_SIZE}, surround, undo};
use crate::{js::*, obj};

/// Whether the stage and the section it is in are on.
pub fn stage_enabled(stage: &J, preset: &J) -> bool {
    let pipeline = preset.get("pipeline");
    if !pipeline.truthy() || !stage.truthy() {
        return true;
    }
    let mut section_on = true;
    for s in pipeline.iter() {
        if s.str("name") == "Section" {
            section_on = s.get("enabled").0 != false;
        } else if s.0 == stage.0 {
            return s.bool("enabled") && section_on;
        }
    }
    stage.bool("enabled")
}

pub fn has_apo() -> bool {
    let apo = state().get("apoOverlay");
    apo.get("filters").len() > 0 || apo.f64("preampDb").abs() > 1e-4
}

/// Whether a curve has anything to show with what is loaded now.
pub fn curve_available(key: &str) -> bool {
    let s = state();
    match key {
        "baseIem" => s.bool("iemLoaded"),
        "netEqCurve" => has_apo() || s.bool("preset"),
        "preEqChain" => has_apo(),
        "brirPaths" => s.bool("brirLoaded"),
        "surroundDf" => s.at("computed.surroundDf").truthy(),
        _ => true,
    }
}

struct Analysis {
    computed: J,
    norm: f64,
    left: usize,
    right: usize,
    balance: Option<f64>,
    rmse: f64,
    match_pct: f64,
    net_l: Vec<f64>,
    net_r: Vec<f64>,
}

fn points(key: &str) -> (Vec<f64>, Vec<f64>) {
    state().get(key).iter().map(|p| (p.f64("f"), p.f64("db"))).unzip()
}

fn js64(v: &[f64]) -> J {
    Float64Array::from(v).into()
}

fn analyze() -> Option<Analysis> {
    const N: usize = GRID_SIZE;
    let s = state();
    let at = |v: &[f64]| v.as_ptr() as usize;
    let json_of = |key: &str| if s.bool(key) { s.get(key).json() } else { String::new() };
    let (preset, apo) = (json_of("preset"), json_of("apoOverlay"));
    let ((lf, ld), (rf, rd)) = (points("iemPointsL"), points("iemPointsR"));

    let spectra = s.get("brirGridSpectra");
    let brir = s.bool("brirLoaded") && spectra.truthy();
    let mut packed = Vec::new();
    if brir {
        for path in ["LL", "LR", "RL", "RR"] {
            for part in ["re", "im", "magSq"] {
                let v = spectra.get(path).get(part).f64s();
                packed.extend_from_slice(v.get(..N)?);
            }
        }
    }

    // Surround: 1 = on without its spectra, 2 = with them (magSqL, magSqR).
    let surround = s.at("upmix71.enabled").truthy();
    let aggregate = surround::aggregate();
    let mode = surround as i32 + aggregate.is_some() as i32;
    let mags = aggregate.as_ref().map_or(vec![], |a| [a.left.as_slice(), &a.right].concat());

    let (kind, slope, (tf, td)): (i32, f64, (Vec<f64>, Vec<f64>)) = match &target().kind {
        TargetKind::Flat => (0, 0.0, Default::default()),
        TargetKind::Tilt { db_per_oct } => (1, *db_per_oct, Default::default()),
        TargetKind::Points(p) => (2, 0.0, p.iter().copied().unzip()),
    };
    let visible = s.get("visibleCurves");
    let want_preapo = visible.bool("preEqChain");
    let want_paths = visible.bool("brirPaths") && brir;
    let or0 = |key: &str| Some(s.f64(key)).filter(|v| v.is_finite()).unwrap_or(0.0);
    let (octaves, power) = (or0("smoothOctaves"), s.str("smoothDomain") == "power");

    // base L/R, net L/R, final L/R, target, before APO, unsmoothed net L/R
    let mut out: [Vec<f64>; 10] = std::array::from_fn(|_| vec![0.0; N]);
    let mut paths = vec![0.0; if want_paths { 4 * N } else { 0 }];
    let mut meta = [0.0f64; 8];
    let o: [usize; 10] = std::array::from_fn(|i| out[i].as_mut_ptr() as usize);
    let opt = |v: &[f64]| if v.is_empty() { 0 } else { at(v) };
    let text = |t: &str| if t.is_empty() { (0, 0) } else { (t.as_ptr() as usize, t.len() as i32) };
    let ((preset_ptr, preset_len), (apo_ptr, apo_len)) = (text(&preset), text(&apo));
    let rc = ash_core::analyze_chain::analyze_chain(
        at(grid()), N as i32,
        at(&lf), at(&ld), lf.len() as i32,
        at(&rf), at(&rd), rf.len() as i32,
        sample_rate(), octaves, power as i32,
        match s.str("anchorMode").as_str() { "linked" => 1, "independent" => 2, _ => 0 },
        or0("offsetTrimDb"),
        preset_ptr, preset_len, apo_ptr, apo_len,
        brir as i32,
        match s.str("brirSumMode").as_str() { "ipsi" => 1, "coherent" => 2, _ => 0 },
        s.bool("brirNorm1k") as i32,
        or0("dwPercent"),
        opt(&packed),
        kind, slope, opt(&tf), opt(&td), tf.len() as i32,
        want_preapo as i32, want_paths as i32,
        o[0], o[1], o[2], o[3], o[4], o[5], o[6],
        if want_preapo { o[7] } else { 0 },
        if want_paths { paths.as_mut_ptr() as usize } else { 0 },
        meta.as_mut_ptr() as usize,
        o[8], o[9],
        mode, opt(&mags), aggregate.as_ref().map_or(0.0, |a| a.norm),
    );
    if rc != 1 {
        return None;
    }

    let path = |i: usize| js64(&paths[i * N..(i + 1) * N]);
    let surround_df = aggregate.map_or(NULL, |a| {
        let db: Vec<f64> = a.mean.iter().map(|m| 10.0 * (m * a.mean_norm).max(1e-30).log10()).collect();
        obj! { "avg" => js64(&smooth(&db, octaves, power)) }
    });
    let [rmse, match_pct, left, right, has_balance, balance, norm, _] = meta;
    let computed = obj! {
        "baseL" => js64(&out[0]), "baseR" => js64(&out[1]),
        "netDspL" => js64(&out[2]), "netDspR" => js64(&out[3]),
        "preApoR" => if want_preapo { js64(&out[7]) } else { NULL },
        "finalL" => js64(&out[4]), "finalR" => js64(&out[5]),
        "targetCurve" => js64(&out[6]),
        "brirPaths" => if want_paths { obj! { "LL" => path(0), "LR" => path(1), "RL" => path(2), "RR" => path(3) } } else { NULL },
        "surroundDf" => surround_df,
        "targetRmseDb" => rmse,
        "targetMatchPct" => match_pct,
    };
    let [.., net_l, net_r] = out;
    Some(Analysis {
        computed, norm, rmse, match_pct, net_l, net_r,
        left: left as usize,
        right: right as usize,
        balance: (has_balance != 0.0).then_some(balance),
    })
}

fn smooth(db: &[f64], octaves: f64, power: bool) -> Vec<f64> {
    let step = (grid()[1] / grid()[0]).log2();
    let sigma_bins = octaves / (2.0 * (2.0 * std::f64::consts::LN_2).sqrt()) / step;
    if octaves <= 1e-5 || sigma_bins < 0.25 {
        return db.to_vec();
    }
    let mut out = vec![0.0; db.len()];
    ash_core::spectrum::octave_smoothing(db, step, octaves, power, &mut out);
    out
}

fn mean_1k(db: &[f64]) -> f64 {
    let band: Vec<f64> = grid().iter().zip(db).filter(|(f, _)| (891.0..=1122.0).contains(*f)).map(|(_, v)| *v).collect();
    band.iter().sum::<f64>() / band.len().max(1) as f64
}

fn show(a: &Analysis, skip_audio: bool) {
    let s = state();
    let preset = s.get("preset");
    let stages: Vec<J> = preset.get("pipeline").iter().collect();
    let empty = !s.bool("iemLoaded") && !s.bool("brirLoaded") && a.left == 0 && a.right == 0
        && stages.iter().all(|st| !st.bool("enabled") || st.str("name") == "Section");
    id("emptyCanvasHint").class("hidden", !empty);

    let mut badge = format!("Target RMSE: {} dB ", fix(a.rmse, 2));
    badge += &if empty { "(flat)".to_string() } else { format!("(±1.5dB: {}%)", fix(a.match_pct, 1)) };
    if s.at("upmix71.enabled").truthy() {
        badge += if surround::aggregate().is_some() { " · Virtual Surround DF" } else { " · Virtual Surround (HRIR)" };
    }
    text_of("complianceBadge", &badge);

    for (side, name, count, net, on) in [
        ("left", "LEFT (L)", a.left, &a.net_l, "w-2 h-2 rounded-full bg-cyan-400"),
        ("right", "RIGHT (R)", a.right, &a.net_r, "w-2 h-2 rounded-full bg-orange-400"),
    ] {
        let plural = if count == 1 { "" } else { "s" };
        text_of(&format!("{side}EqSummaryText"), &format!("{name}: {count} filter{plural} | {} dB @ 1k", signed(mean_1k(net), 2)));
        id(&format!("{side}EqDot")).set("className", if count > 0 { on } else { "w-2 h-2 rounded-full bg-slate-600" });
    }

    let diff = a.net_l.iter().zip(&a.net_r).fold(0.0f64, |m, (l, r)| m.max((l - r).abs()));
    let (text, look) = if a.left == 0 && a.right == 0 && a.balance.is_none() {
        ("No Active EQ Filters".to_string(), "text-slate-200")
    } else if diff < 0.05 {
        ("Matched Stereo EQ (L+R Linked)".to_string(), "bg-emerald-400/[0.18] border-emerald-300/40 text-emerald-100")
    } else {
        (format!("Asymmetric L/R EQ Active (Δmax {} dB)", fix(diff, 2)), "bg-amber-400/20 border-amber-300/45 text-amber-100")
    };
    let sym = id("symmetryStatusBadge");
    sym.set("textContent", text);
    sym.set("className", format!("lg-pill inline-flex items-center gap-1.5 px-3 py-1 font-mono text-[11px] {look}"));

    let pill = id("balanceStatusPill");
    pill.class("hidden", a.balance.is_none());
    if let Some(b) = a.balance {
        let (sign, side) = if b > 0.0 { ("+", "L") } else { ("", "R") };
        pill.set("textContent", format!("Balance: {sign}{} ({side} attenuated)", fix(b, 2)));
    }

    let count = |names: &[&str]| stages.iter().filter(|st| names.contains(&st.str("name").as_str())).count();
    text_of("sectionCountBadge", &format!("Sections: {} | PEQ Blocks: {}", count(&["Section"]), count(&["15Band PEQ", "PEQ"])));
    text_of("apoTabCount", &s.at("apoOverlay.filters").len().to_string());

    for button in doc().all(".legend-toggle") {
        button.class("hidden", !curve_available(&button.at("dataset.curve").text()));
    }
    graph::render();
    if !skip_audio {
        engine::schedule();
    }
}

/// `skip_audio`: only the graph; the audio already follows (live parameter
/// changes) or does not change.
pub fn recalculate(skip_audio: bool) {
    if super::brir::pending() {
        super::brir::analyze();
    }
    undo::bump();
    if let Some(a) = analyze() {
        let s = state();
        s.set("computed", &a.computed);
        s.set("brirNormLinear", a.norm);
        show(&a, skip_audio);
    }
}

pub fn init() {
    expose("recalculateAll", |[opts, ..]| {
        recalculate(opts.bool("skipAudio"));
        DONE
    });
    expose("isCurveAvailable", |[key, ..]| Ok(curve_available(&key.text()).into()));
    expose("isPipelineStageEffectivelyEnabled", |[stage, preset, ..]| {
        Ok(stage_enabled(&stage, &preset.or(state().get("preset"))).into())
    });
}
