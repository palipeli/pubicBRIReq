//! R2 MUSHRA pure helpers from `js/mushra-loudness-and-generation.js`:
//! FNV-1a/mulberry32 seeded RNG + Fisher-Yates shuffle/sample, score
//! bands, ITU-R BS.1770-4 K-weighting coefficients + DF2 biquad buffer
//! application, preset clone/tuning-section transforms, and the static
//! variant-spec table (`buildMushraEqVariantSpecs` minus the
//! `analyzePresetMetrics` peak analysis, which stays with the ash-core
//! kernels — callers pass peak_freq/peak_cut in). Oracle:
//! `tests/r2-oracle.mjs`. Rendering/LOUFS measurement and all DOM/state
//! orchestration stay JS-side.

use serde_json::{json, Value};

// ---------------------------------------------------------------------------
// Seeded RNG (JS Math.imul semantics on u32 bit patterns).
// ---------------------------------------------------------------------------

pub struct SeededRng {
    state: u32,
}

impl SeededRng {
    pub fn new(seed: &str) -> SeededRng {
        let mut h: u32 = 2166136261;
        for unit in seed.encode_utf16() {
            h ^= unit as u32;
            h = h.wrapping_mul(16777619);
        }
        SeededRng { state: h }
    }

    pub fn next_f64(&mut self) -> f64 {
        let mut a = self.state.wrapping_add(0x6D2B79F5);
        self.state = a;
        let mut t = (a ^ (a >> 15)).wrapping_mul(1 | a);
        t = t.wrapping_add((t ^ (t >> 7)).wrapping_mul(61 | t)) ^ t;
        ((t ^ (t >> 14)) as f64) / 4294967296.0
    }
}

/// mushraShuffleInPlace over indices 0..len (Fisher-Yates, JS order).
pub fn shuffle_indices(len: usize, seed: &str) -> Vec<u32> {
    let mut rng = SeededRng::new(seed);
    let mut idx: Vec<u32> = (0..len as u32).collect();
    shuffle_with(&mut idx, &mut rng);
    idx
}

pub fn shuffle_with(idx: &mut [u32], rng: &mut SeededRng) {
    if idx.len() < 2 {
        return;
    }
    for i in (1..idx.len()).rev() {
        let j = (rng.next_f64() * (i as f64 + 1.0)).floor() as usize;
        idx.swap(i, j);
    }
}

/// mushraSample(pool, n, rng) index plan: shuffle all, take first n.
pub fn sample_indices(len: usize, n: i32, seed: &str) -> Vec<u32> {
    let mut v = shuffle_indices(len, seed);
    let take = (n.max(0) as usize).min(len);
    v.truncate(take);
    v
}

#[cfg_attr(feature = "ffi", no_mangle)]
pub extern "C" fn mushra_rng_values(
    seed_ptr: usize,
    seed_len: i32,
    count: i32,
    out_ptr: usize,
) -> i32 {
    let n = super::n32(count);
    if out_ptr == 0 {
        return 0;
    }
    let raw = super::sl_u8_c(seed_ptr, super::n32(seed_len));
    let seed = String::from_utf8_lossy(raw);
    let mut rng = SeededRng::new(&seed);
    let out = super::sl_f64(out_ptr, n);
    for v in out.iter_mut() {
        *v = rng.next_f64();
    }
    n as i32
}

#[cfg_attr(feature = "ffi", no_mangle)]
pub extern "C" fn mushra_shuffle_indices(
    len: i32,
    seed_ptr: usize,
    seed_len: i32,
    out_ptr: usize,
) -> i32 {
    let n = super::n32(len);
    if out_ptr == 0 && n > 0 {
        return -1;
    }
    let raw = super::sl_u8_c(seed_ptr, super::n32(seed_len));
    let seed = String::from_utf8_lossy(raw);
    let perm = shuffle_indices(n, &seed);
    super::sl_u32(out_ptr, n).copy_from_slice(&perm);
    n as i32
}

// ---------------------------------------------------------------------------
// Score bands (getMushraScoreBandLabel). Code: 0 Excellent .. 4 Bad.
// ---------------------------------------------------------------------------

pub fn score_band(score: f64) -> (i32, &'static str, &'static str) {
    if score >= 80.0 {
        (0, "Excellent", "text-emerald-300")
    } else if score >= 60.0 {
        (1, "Good", "text-sky-300")
    } else if score >= 40.0 {
        (2, "Fair", "text-amber-300")
    } else if score >= 20.0 {
        (3, "Poor", "text-orange-300")
    } else {
        (4, "Bad", "text-rose-300")
    }
}

#[cfg_attr(feature = "ffi", no_mangle)]
pub extern "C" fn mushra_score_band(score: f64) -> i32 {
    score_band(score).0
}

// ---------------------------------------------------------------------------
// BS.1770 K-weighting (computeItuBs1770KWeightingCoeffs) + applyBiquadBuffer.
// ---------------------------------------------------------------------------

/// Returns [s1, s2], each [b0, b1, b2, a1, a2] (a0 normalized out, as JS).
pub fn bs1770_k_coeffs(fs: f64) -> [[f64; 5]; 2] {
    let (f0_1, g_1, q_1) = (1681.974450955533f64, 3.999843853973347f64, 0.7071752369554196f64);
    let k1 = (std::f64::consts::PI * f0_1 / fs).tan();
    let vh = 10f64.powf(g_1 / 20.0);
    let vb = vh.powf(0.4996667741545416);
    let a0_1 = 1.0 + k1 / q_1 + k1 * k1;
    let s1 = [
        (vh + (vb * k1) / q_1 + k1 * k1) / a0_1,
        (2.0 * (k1 * k1 - vh)) / a0_1,
        (vh - (vb * k1) / q_1 + k1 * k1) / a0_1,
        (2.0 * (k1 * k1 - 1.0)) / a0_1,
        (1.0 - k1 / q_1 + k1 * k1) / a0_1,
    ];
    let (f0_2, q_2) = (38.13547087602444f64, 0.5003270373238773f64);
    let k2 = (std::f64::consts::PI * f0_2 / fs).tan();
    let a0_2 = 1.0 + k2 / q_2 + k2 * k2;
    let s2 = [
        1.0 / a0_2,
        -2.0 / a0_2,
        1.0 / a0_2,
        (2.0 * (k2 * k2 - 1.0)) / a0_2,
        (1.0 - k2 / q_2 + k2 * k2) / a0_2,
    ];
    [s1, s2]
}

#[cfg_attr(feature = "ffi", no_mangle)]
pub extern "C" fn mushra_k_coeffs_json(fs: f64, out_ptr: usize, out_cap: i32) -> i32 {
    let [s1, s2] = bs1770_k_coeffs(fs);
    let stage = |c: &[f64; 5]| json!({ "b0": c[0], "b1": c[1], "b2": c[2], "a1": c[3], "a2": c[4] });
    let v = json!({ "s1": stage(&s1), "s2": stage(&s2) });
    super::write_text_out(&v.to_string(), out_ptr, out_cap)
}

/// DF2 transposed form identical to JS applyBiquadBuffer.
pub fn apply_biquad_buffer(src: &[f64], dst: &mut [f64], c: &[f64; 5]) {
    let (b0, b1, b2, a1, a2) = (c[0], c[1], c[2], c[3], c[4]);
    let (mut z1, mut z2) = (0.0f64, 0.0f64);
    for i in 0..src.len().min(dst.len()) {
        let x = src[i];
        let y = b0 * x + z1;
        z1 = b1 * x - a1 * y + z2;
        z2 = b2 * x - a2 * y;
        dst[i] = y;
    }
}

#[cfg_attr(feature = "ffi", no_mangle)]
pub extern "C" fn mushra_apply_biquad(
    src_ptr: usize,
    dst_ptr: usize,
    len: i32,
    coeff_ptr: usize,
) -> i32 {
    let n = super::n32(len);
    if src_ptr == 0 || dst_ptr == 0 || coeff_ptr == 0 {
        return 0;
    }
    let src = super::sl_f64_c(src_ptr, n);
    let coeffs = super::sl_f64_c(coeff_ptr, 5);
    if coeffs.len() < 5 {
        return 0;
    }
    let c = [coeffs[0], coeffs[1], coeffs[2], coeffs[3], coeffs[4]];
    let dst = super::sl_f64(dst_ptr, n);
    let src_owned: Vec<f64> = src.to_vec();
    apply_biquad_buffer(&src_owned, dst, &c);
    1
}

// ---------------------------------------------------------------------------
// Preset clone / tuning-section transforms.
// ---------------------------------------------------------------------------

pub fn clone_preset_clean(src: Option<&Value>) -> Value {
    match src {
        None => json!({ "name": "MUSHRA Baseline", "pipeline": [] }),
        Some(v) => {
            let mut c = v.clone();
            if !c.get("pipeline").map(|p| p.is_array()).unwrap_or(false) {
                if let Some(o) = c.as_object_mut() {
                    o.insert("pipeline".into(), json!([]));
                }
            }
            c
        }
    }
}

/// appendTuningSectionToPreset core (mutates the preset Value).
pub fn append_tuning_section(preset: &mut Value, section_title: &str, bands: &[Value]) {
    let pipe = preset
        .as_object_mut()
        .expect("preset object")
        .entry("pipeline")
        .or_insert_with(|| json!([]));
    let pipe = pipe.as_array_mut().expect("pipeline array");
    pipe.push(json!({
        "name": "Section",
        "enabled": true,
        "parameters": { "cm": section_title },
    }));
    let mut peq = json!({ "name": "15Band PEQ", "enabled": true, "parameters": { "mg": 0 } });
    super::parsers::normalize_peq_stage(&mut peq);
    let params = peq
        .as_object_mut()
        .unwrap()
        .get_mut("parameters")
        .unwrap()
        .as_object_mut()
        .unwrap();
    for (idx, b) in bands.iter().take(15).enumerate() {
        let t = b.get("t").and_then(|v| v.as_str()).filter(|s| !s.is_empty()).unwrap_or("pk").to_string();
        params.insert(format!("e{idx}"), json!(true));
        params.insert(format!("t{idx}"), json!(t));
        params.insert(format!("f{idx}"), b.get("f").cloned().unwrap_or(Value::Null));
        params.insert(format!("g{idx}"), b.get("g").cloned().unwrap_or(Value::Null));
        params.insert(format!("q{idx}"), b.get("q").cloned().unwrap_or(Value::Null));
    }
    pipe.push(peq);
}

#[cfg_attr(feature = "ffi", no_mangle)]
pub extern "C" fn mushra_clone_preset_json(
    src_ptr: usize,
    src_len: i32,
    out_ptr: usize,
    out_cap: i32,
) -> i32 {
    let src = super::json_from_bytes(src_ptr, src_len);
    let v = clone_preset_clean(src.as_ref());
    super::write_text_out(&v.to_string(), out_ptr, out_cap)
}

#[cfg_attr(feature = "ffi", no_mangle)]
pub extern "C" fn mushra_append_tuning_json(
    in_ptr: usize,
    in_len: i32,
    out_ptr: usize,
    out_cap: i32,
) -> i32 {
    let Some(mut input) = super::json_from_bytes(in_ptr, in_len) else {
        return -1;
    };
    let title = input
        .get("sectionTitle")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    let bands: Vec<Value> = input
        .get("bands")
        .and_then(|v| v.as_array())
        .cloned()
        .unwrap_or_default();
    let Some(preset) = input.get_mut("preset") else {
        return -1;
    };
    append_tuning_section(preset, &title, &bands);
    super::write_text_out(&preset.to_string(), out_ptr, out_cap)
}

// ---------------------------------------------------------------------------
// Static variant-spec table (buildMushraEqVariantSpecs; biasFn fields are
// represented by their profile parameters only).
// ---------------------------------------------------------------------------

pub fn variant_specs(peak_freq: f64, peak_cut: f64) -> Value {
    let profile = |tilt: f64, bass_db: f64, bass_fc: f64, upper_mid_db: f64, treb_db: f64, treb_fc: f64| {
        json!({
            "tilt": tilt, "bassDb": bass_db, "bassFc": bass_fc,
            "upperMidDb": upper_mid_db, "trebDb": treb_db, "trebFc": treb_fc,
        })
    };
    let peak_name = format!(
        "Target: Peak Tamed ({:.1} dB @ {:.1}k)",
        peak_cut,
        peak_freq / 1000.0
    );
    let peak_desc = format!(
        "Re-solved broad EQ with {:.1} dB suppression around {} Hz while keeping reference resonance filters.",
        peak_cut, peak_freq as i64
    );
    json!([
        {
            "id": "ref",
            "name": "Hidden Reference (Current Preset)",
            "description": "Unmodified loaded preset + BRIR + APO chain.",
            "profile": Value::Null,
        },
        {
            "id": "centered",
            "name": "Bounds-Centered (Auto EQ)",
            "description": "Broad Main Corrections solved to active speaker target (Q > 3.0 & ≥ 4 kHz HpTF preserved).",
            "profile": profile(0.0, 0.0, 95.0, 0.0, 0.0, 6500.0),
        },
        {
            "id": "bass_sub",
            "name": "Target: Sub-Bass Shelf (60 Hz, +2.6 dB)",
            "description": "Re-solved broad EQ toward a 60 Hz sub-bass shelf target (HpTF/peaks preserved).",
            "profile": profile(0.0, 2.6, 60.0, 0.0, 0.0, 6500.0),
        },
        {
            "id": "bass_mid",
            "name": "Target: Mid-Bass Shelf (145 Hz, +2.4 dB)",
            "description": "Re-solved broad EQ toward a 145 Hz punchy mid-bass shelf target (HpTF/peaks preserved).",
            "profile": profile(0.0, 2.4, 145.0, 0.0, 0.0, 6500.0),
        },
        {
            "id": "tilt_warm",
            "name": "Target: Warm Tilt (-0.6 dB/oct)",
            "description": "Re-solved broad EQ to a -0.6 dB/oct downward tilted speaker target (HpTF/peaks preserved).",
            "profile": profile(-0.6, 0.0, 95.0, 0.0, 0.0, 6500.0),
        },
        {
            "id": "tilt_bright",
            "name": "Target: Bright Tilt (+0.6 dB/oct)",
            "description": "Re-solved broad EQ to a +0.6 dB/oct upward tilted speaker target (HpTF/peaks preserved).",
            "profile": profile(0.6, 0.0, 95.0, 0.0, 0.0, 6500.0),
        },
        {
            "id": "upper_mid_fwd",
            "name": "Target: Forward Upper-Mid (+2.0 dB @ 2.6k)",
            "description": "Re-solved broad EQ with +2.0 dB vocal/ear-gain target (HpTF/peaks preserved).",
            "profile": profile(0.0, 0.0, 95.0, 2.0, 0.0, 6500.0),
        },
        {
            "id": "upper_mid_relax",
            "name": "Target: Relaxed Upper-Mid (-2.0 dB @ 2.8k)",
            "description": "Re-solved broad EQ with -2.0 dB relaxed pinna target (HpTF/peaks preserved).",
            "profile": profile(0.0, 0.0, 95.0, -2.0, 0.0, 6500.0),
        },
        {
            "id": "treble_shelf_low",
            "name": "Target: Smooth Treble Shelf (-2.2 dB @ 4.8k)",
            "description": "Re-solved broad EQ toward a -2.2 dB lower-treble shelf target (HpTF/peaks preserved).",
            "profile": profile(0.0, 0.0, 95.0, 0.0, -2.2, 4800.0),
        },
        {
            "id": "treble_shelf_air",
            "name": "Target: Extended Air Shelf (+2.5 dB @ 9k)",
            "description": "Re-solved broad EQ toward a +2.5 dB upper-air shelf target (HpTF/peaks preserved).",
            "profile": profile(0.0, 0.0, 95.0, 0.0, 2.5, 9000.0),
        },
        {
            "id": "peaks_tamed",
            "name": peak_name,
            "description": peak_desc,
            "profile": profile(0.0, 0.0, 95.0, 0.0, peak_cut * 0.4, peak_freq),
        },
    ])
}

#[cfg_attr(feature = "ffi", no_mangle)]
pub extern "C" fn mushra_variant_specs_json(
    peak_freq: f64,
    peak_cut: f64,
    out_ptr: usize,
    out_cap: i32,
) -> i32 {
    let v = variant_specs(peak_freq, peak_cut);
    super::write_text_out(&v.to_string(), out_ptr, out_cap)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn seeded_rng_matches_js_reference_values() {
        let mut r = SeededRng::new("test");
        let got: Vec<f64> = (0..5).map(|_| r.next_f64()).collect();
        let want = [
            0.71710589970462024,
            0.34650851064361632,
            0.26757614384405315,
            0.25105414027348161,
            0.87668605032376945,
        ];
        for (g, w) in got.iter().zip(want) {
            assert!((g - w).abs() < 1e-15, "{g} vs {w}");
        }
        assert_eq!(shuffle_indices(10, "olive"), vec![6, 7, 3, 5, 9, 1, 8, 0, 4, 2]);
    }

    #[test]
    fn score_bands_thresholds() {
        assert_eq!(score_band(100.0).0, 0);
        assert_eq!(score_band(80.0).0, 0);
        assert_eq!(score_band(79.9).0, 1);
        assert_eq!(score_band(60.0).0, 1);
        assert_eq!(score_band(40.0).0, 2);
        assert_eq!(score_band(20.0).0, 3);
        assert_eq!(score_band(19.9).0, 4);
    }

    #[test]
    fn variant_specs_shape() {
        let v = variant_specs(7800.0, -2.8);
        let arr = v.as_array().unwrap();
        assert_eq!(arr.len(), 11);
        assert_eq!(arr[0]["id"], json!("ref"));
        assert_eq!(arr[10]["profile"]["trebDb"], json!(-2.8 * 0.4));
        assert!(arr[10]["name"].as_str().unwrap().contains("-2.8 dB @ 7.8k"));
    }
}
