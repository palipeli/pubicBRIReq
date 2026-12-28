//! R6 briq-surround configuration pure logic ported from `js/briq-surround.js`:
//! state migration (`migrateUpmix71State`), mode/layout resolution,
//! auto-preamp rounding (`upmix71Round1Db` half-even), worst-case
//! coherent-sum estimate, and the 128-word parameter block assembly
//! (`computeUpmix71Params`) delegating matrix/gains/delays to the
//! crate's existing `routing` export. Oracle: `tests/r6-oracle.mjs`.

use serde_json::{json, Value};

pub const MODES: [&str; 6] = ["2.0", "upmix71", "upmix51", "true51", "true71", "downmix71"];
pub const SPEAKERS: [&str; 8] = ["FL", "FR", "C", "LFE", "SL", "SR", "RL", "RR"];

fn js_number(v: Option<&Value>) -> f64 {
    match v {
        Some(Value::Number(n)) => n.as_f64().unwrap_or(f64::NAN),
        Some(Value::String(s)) => {
            let t = s.trim();
            if t.is_empty() {
                0.0
            } else {
                t.parse::<f64>().unwrap_or(f64::NAN)
            }
        }
        Some(Value::Bool(b)) => {
            if *b {
                1.0
            } else {
                0.0
            }
        }
        Some(Value::Null) => 0.0,
        _ => f64::NAN,
    }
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

pub fn mode_of(cfg: Option<&Value>) -> &'static str {
    if let Some(m) = cfg.and_then(|c| c.get("mode")).and_then(|v| v.as_str()) {
        if MODES.contains(&m) {
            return match m {
                "2.0" => "2.0",
                "upmix71" => "upmix71",
                "upmix51" => "upmix51",
                "true51" => "true51",
                "true71" => "true71",
                _ => "downmix71",
            };
        }
    }
    match cfg.and_then(|c| c.get("layout")).and_then(|v| v.as_str()) {
        Some("2.0") => "2.0",
        Some("5.1") => "upmix51",
        _ => "upmix71",
    }
}

pub fn mode_code(mode: &str) -> i32 {
    match mode {
        "upmix71" => 1,
        "upmix51" => 2,
        "true51" => 3,
        "true71" => 4,
        "downmix71" => 5,
        _ => 0,
    }
}

pub fn layout_of_mode(mode: &str) -> &'static str {
    match mode {
        "2.0" => "2.0",
        "upmix51" | "true51" => "5.1",
        _ => "7.1",
    }
}

/// upmix71Round1Db: half-even to 1dp, clamped -100..20.
pub fn round1_db(v: f64) -> f64 {
    (crate::round_half_even(v * 10.0) / 10.0).clamp(-100.0, 20.0)
}

fn set(obj: &mut serde_json::Map<String, Value>, key: &str, val: Value) {
    obj.insert(key.to_string(), val);
}

/// migrateUpmix71State pure core (mutates the cfg object in place).
pub fn migrate_state(cfg: &mut Value) {
    let Some(obj) = cfg.as_object_mut() else {
        return;
    };
    let first_migration = !truthy(obj.get("_migratedV2"));
    if !matches!(obj.get("mode").and_then(|v| v.as_str()), Some(m) if MODES.contains(&m)) {
        let mode = {
            let probe = Value::Object(obj.clone());
            mode_of(Some(&probe)).to_string()
        };
        set(obj, "mode", json!(mode));
    }
    let mode = obj.get("mode").and_then(|v| v.as_str()).unwrap_or("upmix71").to_string();
    let layout = layout_of_mode(&mode).to_string();
    set(obj, "layout", json!(layout));
    if !matches!(obj.get("profile").and_then(|v| v.as_str()), Some("exact") | Some("enhanced")) {
        set(obj, "profile", json!("enhanced"));
    }
    if !matches!(obj.get("centerSymmetrize"), Some(Value::Bool(_))) {
        let enhanced = obj.get("profile").and_then(|v| v.as_str()) == Some("enhanced");
        set(obj, "centerSymmetrize", json!(enhanced));
    }
    if !matches!(
        obj.get("autoPreampMode").and_then(|v| v.as_str()),
        Some("all") | Some("low") | Some("mid") | Some("off")
    ) {
        let legacy_off = matches!(obj.get("autoPreamp"), Some(Value::Bool(false)));
        set(obj, "autoPreampMode", json!(if legacy_off { "off" } else { "all" }));
        if first_migration && !legacy_off {
            set(obj, "preampDb", json!(0));
        }
    }
    let apm = obj.get("autoPreampMode").and_then(|v| v.as_str()).unwrap_or("all").to_string();
    set(obj, "autoPreamp", json!(apm != "off"));
    for (key, lo) in [("frontDirectDb", -12.0), ("centerDirectDb", -18.0)] {
        let v = js_number(obj.get(key));
        let clamped = if !v.is_finite() {
            0.0
        } else {
            (if v == 0.0 { 0.0 } else { v }).clamp(lo, 0.0)
        };
        set(obj, key, json!(clamped));
    }
    if !matches!(obj.get("decorrelateTail"), Some(Value::Bool(_))) {
        set(obj, "decorrelateTail", json!(true));
    }
    if !matches!(obj.get("efficientCore"), Some(Value::Bool(_))) {
        set(obj, "efficientCore", json!(false));
    }
    if !matches!(obj.get("collapsePaths"), Some(Value::Bool(_))) {
        set(obj, "collapsePaths", json!(true));
    }
    let delays_ok = matches!(obj.get("calibDelays"), Some(Value::Array(a)) if a.len() == 8 && a.iter().all(|v| js_number(Some(v)).is_finite()));
    if !delays_ok {
        set(obj, "calibDelays", json!([0, 0, 0, 0, 0, 0, 0, 0]));
    } else if let Some(Value::Array(a)) = obj.get_mut("calibDelays") {
        for v in a.iter_mut() {
            let n = js_number(Some(v));
            let c = if !n.is_finite() { 0.0 } else { n.max(0.0).min(512.0) };
            *v = json!(c);
        }
    }
    set(obj, "_migratedV2", json!(true));
}

/// computeUpmix71AutoPreampDb core: peak_db is the caller-computed
/// 2.0-layout peak estimate for the resolved band mode.
pub fn auto_preamp_db(cfg: &Value, peak_db: f64) -> f64 {
    let mode = match cfg.get("autoPreampMode").and_then(|v| v.as_str()) {
        Some(m @ ("all" | "low" | "mid" | "off")) => m.to_string(),
        _ => {
            if matches!(cfg.get("autoPreamp"), Some(Value::Bool(false))) {
                "off".to_string()
            } else {
                "all".to_string()
            }
        }
    };
    let preamp = js_number(cfg.get("preampDb"));
    let preamp = if preamp == 0.0 || preamp.is_nan() { 0.0 } else { preamp };
    if mode == "off" {
        round1_db(preamp)
    } else {
        round1_db(preamp - peak_db)
    }
}

/// computeUpmix71WorstCaseDb core over a routing matrix + per-speaker
/// linear gains (already layout-gated by the caller, as in JS).
pub fn worst_case_db(matrix: &[f32; 64], gains_lin: &[f64; 8]) -> f64 {
    let mut worst = 0.0f64;
    for slot in 0..8 {
        let mut sum = 0.0f64;
        for s in 0..8 {
            let g = gains_lin[s];
            if g == 0.0 {
                continue;
            }
            sum += (matrix[s * 8 + slot] as f64).abs() * g;
        }
        if sum > worst {
            worst = sum;
        }
    }
    if worst > 0.0 {
        20.0 * worst.log10()
    } else {
        0.0
    }
}

fn rbj_lp(f0: f64, q: f64, fs: f64) -> [f64; 5] {
    let fc = if f0 == 0.0 || f0.is_nan() { 1000.0 } else { f0 }.clamp(1.0, fs * 0.495);
    let qv = if q == 0.0 || q.is_nan() { 0.70710678 } else { q };
    let qq = qv.max(0.05);
    let w0 = 2.0 * std::f64::consts::PI * fc / fs;
    let (sin_w0, cos_w0) = w0.sin_cos();
    let alpha = sin_w0 / (2.0 * qq);
    let a0 = 1.0 + alpha;
    [
        ((1.0 - cos_w0) / 2.0) / a0,
        (1.0 - cos_w0) / a0,
        ((1.0 - cos_w0) / 2.0) / a0,
        (-2.0 * cos_w0) / a0,
        (1.0 - alpha) / a0,
    ]
}

/// computeUpmix71Params assembly (peak_db supplied by the caller, as
/// the JS path obtains it from computeUpmix71AutoPreampDb's estimator).
pub fn params_block(cfg_in: &Value, rate: f64, taps: i32, peak_db: f64) -> [f32; 128] {
    let mut cfg = cfg_in.clone();
    migrate_state(&mut cfg);
    let mode = mode_of(Some(&cfg)).to_string();
    let code = mode_code(&mode);
    let enhanced = cfg.get("profile").and_then(|v| v.as_str()) != Some("exact");
    let is_b = cfg.get("method").and_then(|v| v.as_str()) != Some("A");
    let channels = cfg.get("channels").cloned().unwrap_or(json!({}));
    let lfe_unmuted = enhanced
        && channels.get("LFE").map(|c| !truthy(c.get("muted"))).unwrap_or(false)
        && channels.get("LFE").is_some();
    let mut calib = [0f64; 8];
    let mut gdb = [0f64; 8];
    let mut flags = [0u8; 8];
    for s in 0..8 {
        calib[s] = js_number(cfg.get("calibDelays").and_then(|a| a.get(s)));
        if calib[s].is_nan() {
            calib[s] = 0.0;
        }
        let ch = channels.get(SPEAKERS[s]);
        let g = js_number(ch.and_then(|c| c.get("gainDb")));
        gdb[s] = if g.is_nan() { 0.0 } else { g };
        flags[s] = (if ch.is_some() { 1 } else { 0 }) | if truthy(ch.and_then(|c| c.get("muted"))) { 2 } else { 0 };
    }
    let side_delay = js_number(cfg.get("sideDelaySamples"));
    let rear_delay = js_number(cfg.get("rearDelaySamples"));
    let mut matrix = [0f32; 64];
    let mut gains = [0f32; 8];
    let mut delays = [0f32; 8];
    let _rc = crate::routing(
        code,
        if is_b { 1 } else { 0 },
        if enhanced { 1 } else { 0 },
        if lfe_unmuted { 1 } else { 0 },
        if side_delay.is_nan() { 0.0 } else { side_delay },
        if rear_delay.is_nan() { 0.0 } else { rear_delay },
        calib.as_ptr(),
        gdb.as_ptr(),
        flags.as_ptr(),
        matrix.as_mut_ptr(),
        gains.as_mut_ptr(),
        delays.as_mut_ptr(),
    );
    let mut p = [0f32; 128];
    p[0..64].copy_from_slice(&matrix);
    for s in 0..8 {
        p[64 + s] = gains[s];
        let d_tot = (delays[s] as f64).max(0.0);
        let d_int = d_tot.floor();
        p[72 + s] = d_int as f32;
        p[83 + s] = (d_tot - d_int).clamp(0.0, 0.999) as f32;
    }
    p[80] = 10f64.powf(auto_preamp_db(&cfg, peak_db) / 20.0) as f32;
    p[81] = if !enhanced { 1.0 } else { 0.0 };
    p[82] = taps as f32;
    let lp = rbj_lp(120.0, 0.7071, rate);
    p[91] = lp[0] as f32;
    p[92] = lp[1] as f32;
    p[93] = lp[2] as f32;
    p[94] = lp[3] as f32;
    p[95] = lp[4] as f32;
    p
}

// ---------------------------------------------------------------------------
// Extern C surface (JSON in/out over linear memory, same conventions as
// the prep staging exports).
// ---------------------------------------------------------------------------

fn n32(v: i32) -> usize {
    v.max(0) as usize
}

fn json_from(ptr: usize, len: i32) -> Option<Value> {
    if ptr == 0 || len <= 0 {
        return None;
    }
    let bytes = unsafe { core::slice::from_raw_parts(ptr as *const u8, n32(len)) };
    serde_json::from_slice(bytes).ok()
}

fn write_text(text: &str, out_ptr: usize, out_cap: i32) -> i32 {
    let bytes = text.as_bytes();
    let cap = n32(out_cap);
    if cap < bytes.len() {
        return bytes.len() as i32;
    }
    if out_ptr == 0 {
        return -1;
    }
    let out = unsafe { core::slice::from_raw_parts_mut(out_ptr as *mut u8, cap) };
    out[..bytes.len()].copy_from_slice(bytes);
    bytes.len() as i32
}

#[cfg_attr(feature = "ffi", no_mangle)]
pub extern "C" fn upmix71_migrate_json(cfg_ptr: usize, cfg_len: i32, out_ptr: usize, out_cap: i32) -> i32 {
    let Some(mut cfg) = json_from(cfg_ptr, cfg_len) else {
        return -1;
    };
    migrate_state(&mut cfg);
    write_text(&cfg.to_string(), out_ptr, out_cap)
}

#[cfg_attr(feature = "ffi", no_mangle)]
#[allow(clippy::too_many_arguments)]
pub extern "C" fn upmix71_params_block(
    cfg_ptr: usize,
    cfg_len: i32,
    rate: f64,
    taps: i32,
    peak_db: f64,
    out_ptr: usize,
) -> i32 {
    let Some(cfg) = json_from(cfg_ptr, cfg_len) else {
        return 0;
    };
    if out_ptr == 0 {
        return 0;
    }
    let p = params_block(&cfg, rate, taps, peak_db);
    let out = unsafe { core::slice::from_raw_parts_mut(out_ptr as *mut f32, 128) };
    out.copy_from_slice(&p);
    1
}

#[cfg_attr(feature = "ffi", no_mangle)]
pub extern "C" fn upmix71_auto_preamp_db(cfg_ptr: usize, cfg_len: i32, peak_db: f64) -> f64 {
    match json_from(cfg_ptr, cfg_len) {
        Some(cfg) => auto_preamp_db(&cfg, peak_db),
        None => 0.0,
    }
}

#[cfg_attr(feature = "ffi", no_mangle)]
pub extern "C" fn upmix71_worst_case_db(matrix_ptr: usize, gains_ptr: usize) -> f64 {
    if matrix_ptr == 0 || gains_ptr == 0 {
        return 0.0;
    }
    let matrix: &[f32] = unsafe { core::slice::from_raw_parts(matrix_ptr as *const f32, 64) };
    let gains: &[f64] = unsafe { core::slice::from_raw_parts(gains_ptr as *const f64, 8) };
    let mut m = [0f32; 64];
    let mut g = [0f64; 8];
    m.copy_from_slice(matrix);
    g.copy_from_slice(gains);
    worst_case_db(&m, &g)
}

#[cfg_attr(feature = "ffi", no_mangle)]
pub extern "C" fn upmix71_round1_db(v: f64) -> f64 {
    round1_db(v)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn migrate_defaults() {
        let mut cfg = json!({ "layout": "5.1", "calibDelays": [1, 2] });
        migrate_state(&mut cfg);
        assert_eq!(cfg["mode"], json!("upmix51"));
        assert_eq!(cfg["layout"], json!("5.1"));
        assert_eq!(cfg["profile"], json!("enhanced"));
        assert_eq!(cfg["centerSymmetrize"], json!(true));
        assert_eq!(cfg["autoPreampMode"], json!("all"));
        assert_eq!(cfg["preampDb"], json!(0));
        assert_eq!(cfg["calibDelays"], json!([0, 0, 0, 0, 0, 0, 0, 0]));
        assert_eq!(cfg["_migratedV2"], json!(true));
        // Second migration is idempotent, preampDb preserved.
        cfg["preampDb"] = json!(-3.0);
        migrate_state(&mut cfg);
        assert_eq!(cfg["preampDb"], json!(-3.0));
    }

    #[test]
    fn params_block_layout() {
        let cfg = json!({
            "mode": "upmix71", "profile": "enhanced", "method": "B",
            "channels": { "FL": { "gainDb": 0 } },
            "calibDelays": [0,0,0,0,0,0,0,0],
        });
        let p = params_block(&cfg, 48000.0, 256, -2.0);
        assert_eq!(p[81], 0.0);
        assert_eq!(p[82], 256.0);
        // autoPreamp: mode all -> round1(0 - (-2)) = 2.0 -> lin
        assert!((p[80] - 10f32.powf(2.0 / 20.0)).abs() < 1e-6);
        // LP coeffs present and sane (b0+b1+b2+a1+a2 relationship at DC ~1).
        let dc = (p[91] + p[92] + p[93]) / (1.0 + p[94] + p[95]);
        assert!((dc - 1.0).abs() < 1e-4, "dc={dc}");
    }
}
