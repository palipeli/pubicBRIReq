//! R2 exporters: pure cores of `js/export-handlers.js` (preset JSON
//! export transform + filename sanitize, Equalizer APO text, FR CSV).
//! The download anchor/toast side effects stay JS-side. Oracle:
//! `tests/r2-oracle.mjs`.

use serde_json::{json, Value};

fn truthy(v: Option<&Value>) -> bool {
    match v {
        Some(Value::Bool(b)) => *b,
        Some(Value::Number(n)) => n.as_f64().map(|x| x != 0.0 && x.is_finite()).unwrap_or(false),
        Some(Value::String(s)) => !s.is_empty(),
        Some(_) => true,
        None => false,
    }
}

fn num_or(v: Option<&Value>, def: f64) -> f64 {
    // JS Number(x) || def for the shapes presets carry.
    match v {
        Some(Value::Number(n)) => {
            let x = n.as_f64().unwrap_or(f64::NAN);
            if x == 0.0 || x.is_nan() {
                def
            } else {
                x
            }
        }
        Some(Value::String(s)) => {
            let x: f64 = s.trim().parse().unwrap_or(f64::NAN);
            if x == 0.0 || x.is_nan() {
                def
            } else {
                x
            }
        }
        _ => def,
    }
}

/// JS Number.prototype.toString for the magnitudes APO exports carry
/// (fixtures avoid exponent-range values where JS/Rust notation differs).
fn js_num_string(v: Option<&Value>) -> String {
    match v {
        Some(Value::Number(n)) => {
            if let Some(i) = n.as_i64() {
                i.to_string()
            } else if let Some(u) = n.as_u64() {
                u.to_string()
            } else {
                n.to_string()
            }
        }
        Some(Value::String(s)) => s.clone(),
        Some(Value::Bool(b)) => b.to_string(),
        _ => "undefined".to_string(),
    }
}

fn js_to_fixed(x: f64, digits: usize) -> String {
    format!("{x:.digits$}", digits = digits)
}

// ---------------------------------------------------------------------------
// Preset export.
// ---------------------------------------------------------------------------

pub struct PresetExport {
    pub preset: Value,
    pub filename: String,
    pub wet_levels: Vec<String>,
}

pub fn export_preset(preset: Option<&Value>, timestamp_ms: i64) -> PresetExport {
    let mut obj = match preset {
        Some(p) => p.clone(),
        None => json!({ "name": "Exported preset", "pipeline": [] }),
    };
    let mut wet_levels = Vec::new();
    if let Some(pipe) = obj.get_mut("pipeline").and_then(|p| p.as_array_mut()) {
        for stage in pipe.iter_mut() {
            let Some(o) = stage.as_object_mut() else { continue };
            o.remove("_origParams");
            o.remove("_origIrParams");
            if o.get("name").and_then(|v| v.as_str()) == Some("IR Reverb") {
                let dw = o
                    .get("parameters")
                    .and_then(|p| p.get("dw"))
                    .cloned();
                if let Some(Value::Number(n)) = dw {
                    if let Some(mut d) = n.as_f64() {
                        if d > 12.0 {
                            d = 0.0;
                        } else if d < -96.0 {
                            d = -96.0;
                        }
                        if let Some(p) = o.get_mut("parameters").and_then(|p| p.as_object_mut()) {
                            p.insert("dw".into(), json!(d));
                        }
                        wet_levels.push(format!(
                            "{}{:.1} dB",
                            if d >= 0.0 { "+" } else { "" },
                            d
                        ));
                    }
                }
            }
        }
    }
    if let Some(o) = obj.as_object_mut() {
        o.insert("timestamp".into(), json!(timestamp_ms));
    }
    let name = obj
        .get("name")
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty())
        .unwrap_or("preset");
    let filename = format!(
        "{}.effetune_preset",
        name.chars()
            .map(|c| if c.is_ascii_alphanumeric() || c == '_' || c == '-' {
                c
            } else {
                '_'
            })
            .collect::<String>()
    );
    PresetExport { preset: obj, filename, wet_levels }
}

#[cfg_attr(feature = "ffi", no_mangle)]
pub extern "C" fn preset_export_json(
    preset_ptr: usize,
    preset_len: i32,
    timestamp_ms: f64,
    out_ptr: usize,
    out_cap: i32,
) -> i32 {
    let preset = super::json_from_bytes(preset_ptr, preset_len);
    let out = export_preset(preset.as_ref(), timestamp_ms as i64);
    let wrapped = json!({
        "preset": out.preset,
        "filename": out.filename,
        "wetLevels": out.wet_levels,
    });
    super::write_text_out(&wrapped.to_string(), out_ptr, out_cap)
}

pub fn preset_export_filename(name: &str) -> String {
    export_preset(Some(&json!({ "name": name, "pipeline": [] })), 0).filename
}

// ---------------------------------------------------------------------------
// Equalizer APO text export.
// ---------------------------------------------------------------------------

const APO_TYPE_MAP: [(&str, &str); 8] = [
    ("pk", "PK"),
    ("ls", "LSC"),
    ("hs", "HSC"),
    ("lp", "LPQ"),
    ("hp", "HPQ"),
    ("bp", "BP"),
    ("no", "NO"),
    ("ap", "AP"),
];

fn apo_type(t: &str) -> &'static str {
    APO_TYPE_MAP
        .iter()
        .find(|(k, _)| *k == t)
        .map(|(_, v)| *v)
        .unwrap_or("PK")
}

pub fn export_apo(preset: Option<&Value>, overlay: &Value) -> String {
    let mut lines: Vec<String> = vec![
        "# Exported from MyBRIR — compensated headphone response, BRIR and preset analysis".to_string(),
        format!(
            "Preamp: {} dB",
            js_to_fixed(num_or(overlay.get("preampDb"), 0.0), 2)
        ),
        String::new(),
    ];
    let mut idx = 1usize;
    if let Some(pipe) = preset.and_then(|p| p.get("pipeline")).and_then(|p| p.as_array()) {
        let mut sec_on = true;
        for s in pipe {
            let name = s.get("name").and_then(|v| v.as_str()).unwrap_or("");
            if name == "Section" {
                sec_on = !matches!(s.get("enabled"), Some(Value::Bool(false)));
                continue;
            }
            if !truthy(s.get("enabled")) || !sec_on {
                continue;
            }
            if name == "15Band PEQ" || name == "PEQ" {
                let ch_raw = s.get("channel").and_then(|v| v.as_str()).unwrap_or("");
                let ch = if ch_raw == "L" || ch_raw == "R" { ch_raw } else { "ALL" };
                lines.push(format!("Channel: {ch}"));
                let empty = json!({});
                let p = s.get("parameters").unwrap_or(&empty);
                for b in 0..15 {
                    if !truthy(p.get(format!("e{b}"))) {
                        continue;
                    }
                    let t_raw = p
                        .get(format!("t{b}"))
                        .and_then(|v| v.as_str())
                        .filter(|x| !x.is_empty())
                        .unwrap_or("pk")
                        .to_lowercase();
                    let t = apo_type(&t_raw);
                    let f = js_to_fixed(num_or(p.get(format!("f{b}")), 0.0), 2);
                    let g = js_to_fixed(num_or(p.get(format!("g{b}")), 0.0), 2);
                    let q = js_to_fixed(num_or(p.get(format!("q{b}")), 0.0), 4);
                    lines.push(format!(
                        "Filter {idx}: ON {t} Fc {f} Hz Gain {g} dB Q {q}"
                    ));
                    idx += 1;
                }
                lines.push(String::new());
            }
        }
    }
    if truthy(overlay.get("enabled")) {
        if let Some(filters) = overlay.get("filters").and_then(|v| v.as_array()) {
            if !filters.is_empty() {
                for f in filters {
                    let ch_raw = f.get("channel").and_then(|v| v.as_str()).unwrap_or("");
                    let ch = if ch_raw == "L" || ch_raw == "R" { ch_raw } else { "ALL" };
                    lines.push(format!("Channel: {ch}"));
                    let t_raw = f.get("type").and_then(|v| v.as_str()).unwrap_or("");
                    let t = apo_type(t_raw);
                    let on = if truthy(f.get("enabled")) { "ON" } else { "OFF" };
                    lines.push(format!(
                        "Filter {idx}: {on} {t} Fc {} Hz Gain {} dB Q {}",
                        js_num_string(f.get("f0")),
                        js_num_string(f.get("gainDb")),
                        js_num_string(f.get("q")),
                    ));
                    idx += 1;
                }
            }
        }
    }
    lines.join("\n")
}

#[cfg_attr(feature = "ffi", no_mangle)]
pub extern "C" fn apo_export_text(
    preset_ptr: usize,
    preset_len: i32,
    overlay_ptr: usize,
    overlay_len: i32,
    out_ptr: usize,
    out_cap: i32,
) -> i32 {
    let preset = super::json_from_bytes(preset_ptr, preset_len);
    let overlay = super::json_from_bytes(overlay_ptr, overlay_len).unwrap_or(json!({}));
    let text = export_apo(preset.as_ref(), &overlay);
    super::write_text_out(&text, out_ptr, out_cap)
}

// ---------------------------------------------------------------------------
// FR CSV export.
// ---------------------------------------------------------------------------

pub fn export_csv(freqs: &[f64], curves: [&[f64]; 7]) -> String {
    let mut s = String::from(
        "Frequency_Hz,Base_L_dB,Base_R_dB,Net_DSP_L_dB,Net_DSP_R_dB,Final_L_dB,Final_R_dB,Speaker_Target_dB",
    );
    let n = freqs.len();
    for i in 0..n {
        s.push('\n');
        s.push_str(&js_to_fixed(freqs[i], 3));
        for c in curves {
            s.push(',');
            let v = c.get(i).copied().unwrap_or(f64::NAN);
            s.push_str(&js_to_fixed(v, 4));
        }
    }
    s
}

#[cfg_attr(feature = "ffi", no_mangle)]
#[allow(clippy::too_many_arguments)]
pub extern "C" fn csv_export_text(
    freq_ptr: usize,
    base_l_ptr: usize,
    base_r_ptr: usize,
    net_l_ptr: usize,
    net_r_ptr: usize,
    final_l_ptr: usize,
    final_r_ptr: usize,
    target_ptr: usize,
    n_in: i32,
    out_ptr: usize,
    out_cap: i32,
) -> i32 {
    let n = super::n32(n_in);
    let sl = |p: usize| super::sl_f64_c(p, n);
    let text = export_csv(
        sl(freq_ptr),
        [sl(base_l_ptr), sl(base_r_ptr), sl(net_l_ptr), sl(net_r_ptr), sl(final_l_ptr), sl(final_r_ptr), sl(target_ptr)],
    );
    super::write_text_out(&text, out_ptr, out_cap)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preset_export_strips_and_clamps() {
        let preset = json!({
            "name": "My Preset!",
            "pipeline": [
                { "name": "15Band PEQ", "_origParams": { "x": 1 }, "parameters": { "e0": true } },
                { "name": "IR Reverb", "_origIrParams": {}, "parameters": { "dw": 40 } },
                { "name": "IR Reverb", "parameters": { "dw": -200 } },
                { "name": "IR Reverb", "parameters": { "dw": -15 } },
            ],
        });
        let out = export_preset(Some(&preset), 123);
        assert_eq!(out.filename, "My_Preset_.effetune_preset");
        assert_eq!(out.wet_levels, vec!["+0.0 dB", "-96.0 dB", "-15.0 dB"]);
        let pipe = out.preset["pipeline"].as_array().unwrap();
        assert!(pipe[0].get("_origParams").is_none());
        assert_eq!(pipe[1]["parameters"]["dw"], json!(0.0));
        assert_eq!(out.preset["timestamp"], json!(123));
    }

    #[test]
    fn apo_export_shape() {
        let preset = json!({ "pipeline": [
            { "name": "Section", "enabled": false, "parameters": {} },
            { "name": "15Band PEQ", "enabled": true, "parameters": { "e0": true, "t0": "pk", "f0": 1000, "g0": 6, "q0": 1.41 } },
        ] });
        let overlay = json!({ "enabled": true, "preampDb": -3.5, "filters": [
            { "enabled": true, "type": "hs", "f0": 10000, "gainDb": -5, "q": 0.7, "channel": "L" },
        ] });
        let text = export_apo(Some(&preset), &overlay);
        assert!(text.contains("Preamp: -3.50 dB"));
        assert!(text.contains("Filter 1: ON HSC Fc 10000 Hz Gain -5 dB Q 0.7"));
        assert!(!text.contains("Filter 2"));
    }
}
