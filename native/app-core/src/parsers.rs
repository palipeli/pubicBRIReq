//! R2 parsers: pure cores of `js/brir-fft-and-parsers.js` (IEM text, APO
//! text, PEQ normalization, preset-load transform, auditory window).
//! Oracle: `tests/r2-oracle.mjs` vs the JS originals. DOM/state side
//! effects of the JS wrappers (syncSlotCardVisuals, recalculateAll,
//! toasts) stay JS-side until wiring lands; these functions return the
//! computed values only.

use serde_json::{json, Value};

fn write_json_text(text: &str, out_ptr: usize, out_cap: i32) -> i32 {
    let bytes = text.as_bytes();
    let cap = super::n32(out_cap);
    if cap < bytes.len() {
        return bytes.len() as i32;
    }
    let out = super::sl_u8(out_ptr, cap);
    out[..bytes.len()].copy_from_slice(bytes);
    bytes.len() as i32
}

fn js_number_token(tok: &str) -> f64 {
    // JS Number(token): "" -> 0, junk -> NaN.
    if tok.is_empty() {
        return 0.0;
    }
    tok.parse::<f64>().unwrap_or(f64::NAN)
}

/// parseCompensatedIemText core. channel: 0=BOTH, 1=L, 2=R (ignored when
/// a valid 3-column row exists, exactly as JS). Returns
/// {"left":[[f,db]..],"right":[[f,db]..]|null} — null right = leave the
/// current side unchanged. Err(()) when < 2 valid rows (JS throws).
pub fn parse_iem(raw: &str, channel: i32) -> Result<Value, ()> {
    let mut pts_l: Vec<(f64, f64)> = Vec::new();
    let mut pts_r: Vec<(f64, f64)> = Vec::new();
    let mut has_three = false;
    for line in raw.split('\n') {
        let trimmed = line.trim();
        if trimmed.is_empty()
            || trimmed.starts_with('#')
            || trimmed.starts_with('*')
            || trimmed.starts_with(';')
        {
            continue;
        }
        // A run of separators is one (JS: split(/[\s,;|]+/)).
        let separator = |c: char| c.is_whitespace() || c == ',' || c == ';' || c == '|';
        let inner = trimmed.trim_matches(separator);
        let mut parts: Vec<f64> = inner.split(separator).filter(|t| !t.is_empty()).map(js_number_token).collect();
        if trimmed.starts_with(separator) {
            parts.insert(0, 0.0);
        }
        if trimmed.ends_with(separator) {
            parts.push(0.0);
        }
        if parts.len() >= 2 && parts[0].is_finite() && parts[0] > 0.0 && parts[1].is_finite() {
            let (f, v1) = (parts[0], parts[1]);
            if parts.len() >= 3 && parts[2].is_finite() {
                has_three = true;
                pts_l.push((f, v1));
                pts_r.push((f, parts[2]));
            } else {
                pts_l.push((f, v1));
            }
        }
    }
    if pts_l.len() < 2 {
        return Err(());
    }
    let pairs = |pts: &[(f64, f64)]| -> Value {
        Value::Array(pts.iter().map(|&(f, d)| json!([f, d])).collect())
    };
    let out = if has_three {
        json!({ "left": pairs(&pts_l), "right": pairs(&pts_r) })
    } else if channel == 1 {
        json!({ "left": pairs(&pts_l), "right": Value::Null })
    } else if channel == 2 {
        json!({ "left": Value::Null, "right": pairs(&pts_l) })
    } else {
        json!({ "left": pairs(&pts_l), "right": pairs(&pts_l) })
    };
    Ok(out)
}

#[cfg_attr(feature = "ffi", no_mangle)]
pub extern "C" fn parse_iem_json(
    text_ptr: usize,
    text_len: i32,
    channel: i32,
    out_ptr: usize,
    out_cap: i32,
) -> i32 {
    let raw = super::sl_u8_c(text_ptr, super::n32(text_len));
    let text = String::from_utf8_lossy(raw);
    match parse_iem(&text, channel) {
        Ok(v) => write_json_text(&v.to_string(), out_ptr, out_cap),
        Err(()) => -1,
    }
}

// ---------------------------------------------------------------------------
// Equalizer APO text (JS regexes hand-scanned; no regex dep).
// ---------------------------------------------------------------------------

fn scan_unsigned(s: &[u8], mut i: usize) -> Option<(f64, usize)> {
    let start = i;
    while i < s.len() && s[i].is_ascii_digit() {
        i += 1;
    }
    if i == start {
        return None;
    }
    if i < s.len() && s[i] == b'.' {
        let mut j = i + 1;
        while j < s.len() && s[j].is_ascii_digit() {
            j += 1;
        }
        if j > i + 1 {
            i = j;
        }
    }
    std::str::from_utf8(&s[start..i]).ok()?.parse::<f64>().ok().map(|v| (v, i))
}

fn skip_ws(s: &[u8], mut i: usize) -> usize {
    while i < s.len() && (s[i] as char).is_whitespace() {
        i += 1;
    }
    i
}

fn skip_ws1(s: &[u8], i: usize) -> Option<usize> {
    let j = skip_ws(s, i);
    if j > i {
        Some(j)
    } else {
        None
    }
}

fn eat_ci(s: &[u8], i: usize, word: &[u8]) -> Option<usize> {
    if s.len() >= i + word.len() && s[i..i + word.len()].eq_ignore_ascii_case(word) {
        Some(i + word.len())
    } else {
        None
    }
}

/// parseEqualizerApoText core (filter ids excluded — JS stamps
/// `apo_${Date.now()}_${idx}`; callers assign ids when wiring).
pub fn parse_apo(raw: &str) -> Value {
    let mut preamp_db = 0.0f64;
    let mut current_channel = "BOTH";
    let mut filters: Vec<Value> = Vec::new();
    let type_map = |t: &str| -> &'static str {
        match t {
            "pk" | "peaking" => "pk",
            "ls" | "lsc" | "lowshelf" => "ls",
            "hs" | "hsc" | "highshelf" => "hs",
            "lp" | "lpq" | "lowpass" => "lp",
            "hp" | "hpq" | "highpass" => "hp",
            "bp" | "bandpass" => "bp",
            "no" | "notch" => "no",
            "ap" | "allpass" => "ap",
            _ => "pk",
        }
    };
    for raw_line in raw.split('\n') {
        let line = raw_line.split('#').next().unwrap_or("").trim();
        if line.is_empty() {
            continue;
        }
        let b = line.as_bytes();
        // Preamp: ^Preamp:\s*([+-]?\d+(?:\.\d+)?)\s*dB (case-insensitive)
        if let Some(mut i) = eat_ci(b, 0, b"preamp:") {
            i = skip_ws(b, i);
            if let Some((v, j)) = scan_signed_pre(b, i) {
                let k = skip_ws(b, j);
                if eat_ci(b, k, b"db").is_some() {
                    preamp_db += v;
                    continue;
                }
            }
            continue;
        }
        // Channel: ^Channel:\s*(.+)$
        if let Some(mut i) = eat_ci(b, 0, b"channel:") {
            i = skip_ws(b, i);
            let tok = line[i.min(line.len())..].trim().to_uppercase();
            current_channel = if tok == "L" || tok == "LEFT" || tok == "1" {
                "L"
            } else if tok == "R" || tok == "RIGHT" || tok == "2" {
                "R"
            } else {
                "BOTH"
            };
            continue;
        }
        // Filter line (prefix grammar; trailing junk tolerated like the
        // unanchored-at-end JS regex).
        let Some(mut i) = eat_ci(b, 0, b"filter") else {
            continue;
        };
        // Optional index: (?:\s+\d+)?
        if let Some(j) = skip_ws1(b, i) {
            if let Some((_, k)) = scan_unsigned(b, j) {
                i = k;
            }
        }
        if b.get(i) != Some(&b':') {
            continue;
        }
        i += 1;
        i = skip_ws(b, i);
        let enabled = if let Some(j) = eat_ci(b, i, b"on") {
            // word boundary: next char must be whitespace (regex \s+ after)
            if b.get(j).map(|c| (*c as char).is_whitespace()).unwrap_or(false) {
                i = j;
                true
            } else {
                continue;
            }
        } else if let Some(j) = eat_ci(b, i, b"off") {
            if b.get(j).map(|c| (*c as char).is_whitespace()).unwrap_or(false) {
                i = j;
                false
            } else {
                continue;
            }
        } else {
            continue;
        };
        let Some(j) = skip_ws1(b, i) else { continue };
        i = j;
        let tstart = i;
        while i < b.len() && b[i].is_ascii_alphabetic() {
            i += 1;
        }
        if i == tstart {
            continue;
        }
        let raw_type = line[tstart..i].to_lowercase();
        let Some(j) = skip_ws1(b, i) else { continue };
        i = j;
        let Some(j) = eat_ci(b, i, b"fc") else { continue };
        i = j;
        let Some(j) = skip_ws1(b, i) else { continue };
        i = j;
        let Some((f0v, j)) = scan_unsigned(b, i) else { continue };
        i = j;
        i = skip_ws(b, i);
        let Some(j) = eat_ci(b, i, b"hz") else { continue };
        i = j;
        // Optional Gain clause.
        let mut gain_db = 0.0f64;
        if let Some(mark) = try_gain_clause(b, i) {
            gain_db = mark.0;
            i = mark.1;
        }
        // Optional Q clause.
        let mut q = 0.7071f64;
        if let Some(mark) = try_q_clause(b, i) {
            q = mark.0;
        }
        let f0 = if f0v == 0.0 { 1000.0 } else { f0v };
        filters.push(json!({
            "enabled": enabled,
            "type": type_map(&raw_type),
            "f0": f0,
            "gainDb": gain_db,
            "q": q,
            "channel": current_channel,
        }));
    }
    json!({ "preampDb": preamp_db, "filters": filters })
}

fn scan_signed_pre(s: &[u8], i: usize) -> Option<(f64, usize)> {
    let start = i;
    let mut j = i;
    if j < s.len() && (s[j] == b'+' || s[j] == b'-') {
        j += 1;
    }
    let (v, k) = scan_unsigned(s, j)?;
    let signed = if s[start] == b'-' { -v } else { v };
    Some((signed, k))
}

fn try_gain_clause(b: &[u8], i: usize) -> Option<(f64, usize)> {
    let j = skip_ws1(b, i)?;
    let j = eat_ci(b, j, b"gain")?;
    let j = skip_ws1(b, j)?;
    let (v, j) = scan_signed_pre(b, j)?;
    let j = skip_ws(b, j);
    let j = eat_ci(b, j, b"db")?;
    Some((v, j))
}

fn try_q_clause(b: &[u8], i: usize) -> Option<(f64, usize)> {
    let j = skip_ws1(b, i)?;
    let j = eat_ci(b, j, b"q")?;
    let j = skip_ws1(b, j)?;
    let (v, j) = scan_unsigned(b, j)?;
    Some((v, j))
}

#[cfg_attr(feature = "ffi", no_mangle)]
pub extern "C" fn parse_apo_json(
    text_ptr: usize,
    text_len: i32,
    out_ptr: usize,
    out_cap: i32,
) -> i32 {
    let raw = super::sl_u8_c(text_ptr, super::n32(text_len));
    let text = String::from_utf8_lossy(raw);
    write_json_text(&parse_apo(&text).to_string(), out_ptr, out_cap)
}

// ---------------------------------------------------------------------------
// PEQ normalization + preset-load transform (JSON Value level).
// ---------------------------------------------------------------------------

const NON_GAIN_TYPES: [&str; 6] = ["lp", "hp", "bp", "no", "notch", "ap"];

pub fn is_non_gain_type(t: &str) -> bool {
    NON_GAIN_TYPES.contains(&t)
}

fn json_num(x: f64) -> Value {
    // JS JSON.stringify prints integral floats without a decimal point.
    if x.fract() == 0.0 && x.abs() < 9.0e15 {
        json!(x as i64)
    } else {
        json!(x)
    }
}

/// normalizePeqStageParameters core (mutates the stage Value).
pub fn normalize_peq_stage(stage: &mut Value) {
    let default_freqs: Vec<f64> = super::assets::targets()
        .map(|t| t.default_15_band_freqs)
        .unwrap_or_default();
    let obj = stage.as_object_mut().expect("stage object");
    if !obj.get("parameters").map(|p| p.is_object()).unwrap_or(false) {
        obj.insert("parameters".into(), json!({}));
    }
    let p = obj.get_mut("parameters").unwrap();
    let params = p.as_object_mut().unwrap();
    if !params.get("mg").map(|v| v.is_number()).unwrap_or(false) {
        params.insert("mg".into(), json!(0));
    }
    for b in 0..15 {
        let fk = format!("f{b}");
        if !params.get(&fk).map(|v| v.is_number()).unwrap_or(false) {
            let d = default_freqs.get(b).copied().unwrap_or(1000.0);
            params.insert(fk, json_num(d));
        }
        let gk = format!("g{b}");
        if !params.get(&gk).map(|v| v.is_number()).unwrap_or(false) {
            params.insert(gk, json!(0));
        }
        let qk = format!("q{b}");
        if !params.get(&qk).map(|v| v.is_number()).unwrap_or(false) {
            params.insert(qk, json!(1));
        }
        let tk = format!("t{b}");
        if !params.get(&tk).map(|v| v.is_string()).unwrap_or(false) {
            params.insert(tk, json!("pk"));
        }
        let ek = format!("e{b}");
        if !params.get(&ek).map(|v| v.is_boolean()).unwrap_or(false) {
            params.insert(ek, json!(false));
        }
    }
    let need_snapshot = match obj.get("_origParams") {
        Some(Value::Null) | None => true,
        Some(Value::Bool(false)) => true,
        Some(Value::Number(n)) => n.as_f64() == Some(0.0),
        Some(Value::String(s)) => s.is_empty(),
        Some(_) => false,
    };
    if need_snapshot {
        let snap = obj.get("parameters").cloned().unwrap_or(json!({}));
        obj.insert("_origParams".into(), snap);
    }
}

/// loadEffeTunePresetObject pure transform. Returns (preset, repaired).
pub fn preset_load_transform(parsed: &Value) -> Result<(Value, bool), ()> {
    let pipeline = parsed
        .get("pipeline")
        .and_then(|p| p.as_array())
        .ok_or(())?;
    let _ = pipeline;
    let mut cloned = parsed.clone();
    let mut repaired = false;
    let stages = cloned
        .get_mut("pipeline")
        .and_then(|p| p.as_array_mut())
        .ok_or(())?;
    for stage in stages.iter_mut() {
        if !stage.get("enabled").map(|v| v.is_boolean()).unwrap_or(false) {
            if let Some(o) = stage.as_object_mut() {
                o.insert("enabled".into(), json!(true));
            }
        }
        let name = stage.get("name").and_then(|v| v.as_str()).unwrap_or("").to_string();
        if name == "15Band PEQ" || name == "PEQ" {
            normalize_peq_stage(stage);
        } else if name == "IR Reverb" {
            let needs_params = !stage
                .get("parameters")
                .map(|p| p.is_object())
                .unwrap_or(false);
            if needs_params {
                if let Some(o) = stage.as_object_mut() {
                    o.insert("parameters".into(), json!({}));
                }
            }
            let mut dw_clamped: Option<f64> = None;
            if let Some(dw) = stage
                .get("parameters")
                .and_then(|p| p.get("dw"))
                .and_then(|v| v.as_f64())
            {
                if dw > 12.0 || dw < -96.0 {
                    dw_clamped = Some(dw.clamp(-96.0, 12.0));
                    repaired = true;
                }
            }
            if let Some(c) = dw_clamped {
                if let Some(p) = stage.get_mut("parameters").and_then(|p| p.as_object_mut()) {
                    p.insert("dw".into(), json!(c));
                }
            }
            let snap = stage.get("parameters").cloned().unwrap_or(json!({}));
            if let Some(o) = stage.as_object_mut() {
                o.insert("_origIrParams".into(), snap);
            }
        }
    }
    Ok((cloned, repaired))
}

#[cfg_attr(feature = "ffi", no_mangle)]
pub extern "C" fn normalize_peq_json(
    stage_ptr: usize,
    stage_len: i32,
    out_ptr: usize,
    out_cap: i32,
) -> i32 {
    let raw = super::sl_u8_c(stage_ptr, super::n32(stage_len));
    let mut stage: Value = match serde_json::from_slice(raw) {
        Ok(v) => v,
        Err(_) => return -1,
    };
    normalize_peq_stage(&mut stage);
    write_json_text(&stage.to_string(), out_ptr, out_cap)
}

#[cfg_attr(feature = "ffi", no_mangle)]
pub extern "C" fn preset_load_json(
    preset_ptr: usize,
    preset_len: i32,
    out_ptr: usize,
    out_cap: i32,
) -> i32 {
    let raw = super::sl_u8_c(preset_ptr, super::n32(preset_len));
    let parsed: Value = match serde_json::from_slice(raw) {
        Ok(v) => v,
        Err(_) => return -1,
    };
    match preset_load_transform(&parsed) {
        Ok((preset, repaired)) => {
            let wrapped = json!({ "preset": preset, "repairedLegacyIrDw": repaired });
            write_json_text(&wrapped.to_string(), out_ptr, out_cap)
        }
        Err(()) => -1,
    }
}

// ---------------------------------------------------------------------------
// Auditory window + small helpers.
// ---------------------------------------------------------------------------

pub fn auditory_window_into(samples: &[f64], fs: f64, mode: i32, out: &mut [f64]) {
    let len = samples.len().min(out.len());
    out.fill(0.0);
    if mode == 0 {
        out[..len].copy_from_slice(&samples[..len]);
        return;
    }
    let (cutoff_sec, fade_sec) = if mode == 1 {
        (0.020, 0.003)
    } else {
        (0.050, 0.005)
    };
    let cutoff = (cutoff_sec * fs).round().min(len as f64) as usize;
    let fade = ((fade_sec * fs).round() as i64).max(1) as usize;
    let fade_start = cutoff.saturating_sub(fade);
    for i in 0..cutoff {
        if i < fade_start {
            out[i] = samples[i];
        } else {
            let u = (i - fade_start) as f64 / fade as f64;
            let w = 0.5 * (1.0 + (std::f64::consts::PI * u).cos());
            out[i] = samples[i] * w;
        }
    }
}

#[cfg_attr(feature = "ffi", no_mangle)]
pub extern "C" fn auditory_window(
    in_ptr: usize,
    len: i32,
    fs: f64,
    mode: i32,
    out_ptr: usize,
) -> i32 {
    let n = super::n32(len);
    if in_ptr == 0 || out_ptr == 0 {
        return 0;
    }
    let input = super::sl_f64_c(in_ptr, n);
    let out = super::sl_f64(out_ptr, n);
    auditory_window_into(input, fs, mode, out);
    1
}

#[cfg_attr(feature = "ffi", no_mangle)]
pub extern "C" fn next_power_of_2(n: i32) -> i32 {
    let mut p: i64 = 1;
    let target = n as i64;
    while p < target {
        p <<= 1;
    }
    p as i32
}

/// WAV channel-layout decision from parseWavBuffer:
/// 4 = first four direct, 2 = stereo ipsilateral map, 1 = mono duplicate.
#[cfg_attr(feature = "ffi", no_mangle)]
pub extern "C" fn wav_layout_code(num_channels: i32) -> i32 {
    if num_channels >= 4 {
        4
    } else if num_channels == 2 {
        2
    } else {
        1
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn iem_three_col_and_single_col() {
        let v = parse_iem("20 1.5 2.5\n100 -1 0.5\n1000 0 0\n", 0).unwrap();
        assert_eq!(v["left"].as_array().unwrap().len(), 3);
        assert_eq!(v["right"].as_array().unwrap().len(), 3);
        let v2 = parse_iem("# c\n20 1.5\n100 -1\n1000 0\n", 1).unwrap();
        assert_eq!(v2["right"], Value::Null);
    }

    #[test]
    fn iem_runs_of_separators_are_one() {
        let v = parse_iem("20,  3\n100 \t 1.5\n1000 , 0\n", 0).unwrap();
        assert_eq!(v["left"], parse_iem("20 3\n100 1.5\n1000 0\n", 0).unwrap()["left"]);
        assert_eq!(v["left"].as_array().unwrap().len(), 3);
    }

    #[test]
    fn apo_parses_preamp_channel_filter() {
        let v = parse_apo("Preamp: -3.5 dB\nChannel: L\nFilter 1: ON PK Fc 1000 Hz Gain 6 dB Q 1.41\nFilter 2: OFF LPQ Fc 200 Hz Q 0.7071\n");
        assert_eq!(v["preampDb"], json!(-3.5));
        let f = v["filters"].as_array().unwrap();
        assert_eq!(f.len(), 2);
        assert_eq!(f[0]["type"], json!("pk"));
        assert_eq!(f[0]["channel"], json!("L"));
        assert_eq!(f[1]["enabled"], json!(false));
        assert_eq!(f[1]["q"], json!(0.7071));
    }

    #[test]
    fn normalize_defaults_and_snapshot() {
        let mut stage = json!({ "name": "15Band PEQ", "parameters": { "mg": "x", "e0": true, "t0": "ls" } });
        normalize_peq_stage(&mut stage);
        let p = &stage["parameters"];
        assert_eq!(p["mg"], json!(0));
        assert_eq!(p["f0"], json!(25));
        assert_eq!(p["f14"], json!(16000));
        assert_eq!(p["t0"], json!("ls"));
        assert!(stage.get("_origParams").is_some());
    }

    #[test]
    fn window_matches_js_shape() {
        let samples: Vec<f64> = (0..48000).map(|i| i as f64).collect();
        let mut out = vec![0.0; samples.len()];
        auditory_window_into(&samples, 48000.0, 2, &mut out);
        assert_eq!(out[0], 0.0);
        assert_eq!(out[2159], 2159.0); // fade starts at 2400-240=2160
        // fade end (2400) -> 0
        assert!(out[2400].abs() < 1e-9, "{}", out[2400]);
    }
}
