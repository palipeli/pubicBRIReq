//! The page's shared state object, the speaker targets and the frequency grid.
//! `window.state` stays a JS object: presets are edited in place by reference,
//! and saved sessions and tests read it.

use app_core::assets::{TargetKind, TargetsFile};
use serde_json::{json, Value};

use crate::js::*;

pub const GRID_SIZE: usize = 1024;

pub struct Shared {
    pub grid: Vec<f64>,
    pub targets: TargetsFile,
}

thread_local! {
    static SHARED: &'static Shared = Box::leak(Box::new(Shared {
        grid: (0..GRID_SIZE).map(|i| 20.0 * 1000f64.powf(i as f64 / (GRID_SIZE - 1) as f64)).collect(),
        targets: app_core::assets::targets().expect("built-in speaker targets"),
    }));
}

pub fn shared() -> &'static Shared {
    SHARED.with(|s| *s)
}

pub fn grid() -> &'static [f64] {
    &shared().grid
}

pub fn target() -> &'static app_core::assets::SpeakerTarget {
    let wanted = state().str("speakerTargetId");
    let all = &shared().targets.targets;
    let by_id = |id: &str| all.iter().find(|t| t.id == id);
    by_id(&wanted).or_else(|| by_id("olive_all")).expect("default speaker target")
}

/// The active target in dB at the given frequencies.
pub fn target_db(freqs: &[f64]) -> Vec<f64> {
    match &target().kind {
        TargetKind::Flat => vec![0.0; freqs.len()],
        TargetKind::Tilt { db_per_oct } => freqs.iter().map(|f| db_per_oct * (f.max(1e-3) / 1000.0).log2()).collect(),
        TargetKind::Points(points) => pchip(points, freqs),
    }
}

/// Log-frequency PCHIP through `(Hz, dB)` points.
pub fn pchip(points: &[(f64, f64)], freqs: &[f64]) -> Vec<f64> {
    let mut out = vec![0.0; freqs.len()];
    if !points.is_empty() {
        let (f, db): (Vec<f64>, Vec<f64>) = points.iter().copied().unzip();
        ash_core::analyzer::pchip_eval_batch(&f, &db, freqs, &mut out);
    }
    out
}

pub fn unity_baseline() -> J {
    points_js(&shared().targets.unity_baseline)
}

pub fn points_js(points: &[(f64, f64)]) -> J {
    points.iter().map(|&(f, db)| crate::obj! { "f" => f, "db" => db }).collect()
}

pub fn no_apo() -> J {
    from_value(&json!({ "enabled": true, "preampDb": 0.0, "filters": [], "fileName": "" }))
}

pub fn sample_rate() -> f64 {
    let fs = state().f64("sampleRate");
    if fs > 0.0 { fs } else { 48000.0 }
}

/// Defaults of briq-surround (`native/briq-surround`); azimuths are signed,
/// negative = left. Mirrors the reference E-APO layout.
pub fn surround_defaults() -> Value {
    let channel = |azimuth: i32, muted: bool| json!({ "gainDb": 0.0, "muted": muted, "azimuthDeg": azimuth, "elevationDeg": 0 });
    json!({
        "enabled": false,
        "files": true,  // takes the files and tracks
        "live": false,  // takes the live input too; otherwise that keeps its BRIR
        "source": "hrir", // "hrir" (anechoic preview) | "brir" (synthesized room set)
        "brirSetMeta": null, // { key, fs, taps, spaceId, listenerName, generatedAt }
        // "2.0" | "upmix71" | "upmix51" | "true51" | "true71" | "downmix71"
        "mode": "upmix71",
        "layout": "7.1", // derived from the mode
        "profile": "enhanced", // "enhanced" (center-symmetrize + dezipper) | "exact" (upstream E-APO)
        "centerSymmetrize": true,
        "method": "B", // "B" duplication+separation | "A" duplication only
        "sideDelaySamples": 0,
        "rearDelaySamples": 10,
        "autoPreamp": true,
        "autoPreampMode": "all", // "all" (10-19k) | "low" (10-120 Hz) | "mid" (800-1200 Hz)
        "preampDb": -5.8,
        "frontDirectDb": 0, // attenuation of the measured direct arrival on FL/FR/C (dB, <=0)
        "centerDirectDb": 0, // extra attenuation of the real center's direct arrival (dB, <=0; Enhanced only)
        "decorrelateTail": true, // Enhanced: allpass diffusion of the late tail
        "efficientCore": false, // the 512-partition WASM variant (+512 samples latency, fewer MACs)
        "collapsePaths": true, // stereo modes: 8 speakers as 2 basis convolutions (Enhanced)
        "calibDelays": [0, 0, 0, 0, 0, 0, 0, 0], // per-speaker onset trims (samples)
        "channels": {
            "FL": channel(-30, false), "FR": channel(30, false), "C": channel(0, false), "LFE": channel(0, true),
            "SL": channel(-90, false), "SR": channel(90, false), "RL": channel(-135, false), "RR": channel(135, false),
        },
    })
}

fn initial() -> J {
    let s = from_value(&json!({
        "sampleRate": 48000,
        "iemLoaded": false,
        "iemLabel": "None loaded",
        "speakerTargetId": "olive_all",
        "anchorMode": "independent", // (match L/R) | "linked" | "raw"
        "offsetTrimDb": 0.0,
        "preset": null,
        "presetFileName": "",
        "brirLoaded": false,
        "brirFileName": "",
        "brirNumChannels": 0,
        "brirLengthSamples": 0,
        "brirFftSize": 0,
        "brirRawChannels": null,
        "brirGridSpectra": null,
        "brirPreparedFromPreset": false,
        "brirTelemetry": null,
        "brirTimeWindow": "full",
        "brirNorm1k": true,
        "brirNormLinear": 1.0,
        "dwPercent": 100,
        "brirSumMode": "power",
        "channelOrder": "LL_LR_RL_RR",
        "spatial": null, // spatial/model.rs; null: defaults
        "upmix71": surround_defaults(),
        "smoothDomain": "power",
        "activeWorkbenchTab": "effetune",
        "graphToolMode": "eq",
        "yMin": -30, "yMax": 30, "fMin": 20, "fMax": 20000,
        "visibleCurves": {
            "leftFinal": true, "rightFinal": true, "netEqCurve": false, "preEqChain": false,
            "baseIem": true, "speakerTarget": true, "targetBounds": true, "brirPaths": false,
            "surroundDf": true, "liveFft": true,
        },
        "computed": null,
        "hoverIdx": -1,
    }));
    s.set("iemPointsL", unity_baseline());
    s.set("iemPointsR", unity_baseline());
    s.set("smoothOctaves", 1.0 / 12.0);
    s.set("apoOverlay", no_apo());
    for key in ["treeCollapsedSections", "treeExpandedPeqs"] {
        s.set(key, js_sys::Set::new(&wasm_bindgen::JsValue::UNDEFINED));
    }
    s
}

pub fn init() {
    let w = win();
    w.set("state", initial());
    w.set("freqGrid", js_sys::Float64Array::from(grid()));
    w.set("GRID_SIZE", GRID_SIZE as u32);
    w.set("eqDragState", from_value(&json!({
        "active": false, "isNew": false, "stageIdx": -1, "bandIdx": -1,
        "startX": 0, "startY": 0, "startDb": 0, "startGain": 0,
        "moved": false, "qChanged": false, "shelfType": null, "snapshot": null,
    })));
    w.set("hoveredEqHandle", NULL);
    w.set("TARGET_BOUNDS_DB", shared().targets.bounds_db);
}
