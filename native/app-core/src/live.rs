//! R3 live-routing pure decisions from `js/live-routing.js` (+ the
//! ctx-prefs parse in `js/audio-engine.js`): saved device identities,
//! device matching, restart backoff, flow-probe classification,
//! recovery-needed decision, settle wait, tiered meter fps/gap, ctx
//! prefs, getUserMedia constraints, auto-start and Wake Lock gates.
//! The async/platform sides (enumerateDevices, setSinkId, recovery
//! ladder, timers, DOM) stay in JS until the R3 takeover wiring moves
//! them behind web-sys; SAB/MSTP transports remain feature-detected
//! fallbacks gated on `crossOriginIsolated` (R5). Oracle:
//! `tests/r2-oracle.mjs` Part 3.

use serde_json::{json, Value};

// ---------------------------------------------------------------------------
// Small JS-value helpers.
// ---------------------------------------------------------------------------

fn truthy(v: Option<&Value>) -> bool {
    match v {
        Some(Value::Bool(b)) => *b,
        Some(Value::Number(n)) => n.as_f64().map(|x| x != 0.0 && x.is_finite()).unwrap_or(false),
        Some(Value::String(s)) => !s.is_empty(),
        Some(_) => true,
        None => false,
    }
}

fn str_field<'a>(v: &'a Value, key: &str) -> Option<&'a str> {
    v.get(key).and_then(|x| x.as_str())
}

fn non_empty_str(v: Option<&Value>) -> bool {
    matches!(v, Some(Value::String(s)) if !s.is_empty())
}

/// JS parseInt(s, 10): leading whitespace/sign, digit prefix.
pub fn js_parse_int_10(s: &str) -> Option<i64> {
    let bytes = s.as_bytes();
    let mut i = 0;
    while i < bytes.len() && (bytes[i] as char).is_whitespace() {
        i += 1;
    }
    let start = i;
    if i < bytes.len() && (bytes[i] == b'+' || bytes[i] == b'-') {
        i += 1;
    }
    let digits_start = i;
    while i < bytes.len() && bytes[i].is_ascii_digit() {
        i += 1;
    }
    if i == digits_start {
        return None;
    }
    s[start..i].parse::<i64>().ok()
}

// ---------------------------------------------------------------------------
// Saved device identities (getSavedInputIdentity / getSavedOutputIdentity).
// kind: 0 = input, 1 = output. Returns the identity object or Null.
// ---------------------------------------------------------------------------

pub fn saved_identity(prefs: &Value, kind: i32) -> Value {
    let (dev_key, id_key, label_key) = if kind == 0 {
        ("inputDevice", "inputDeviceId", "inputLabel")
    } else {
        ("outputDevice", "outputLabel", "outputLabel")
    };
    let dev = prefs.get(dev_key);
    let dev_ok = match dev {
        Some(Value::Object(_)) => {
            truthy(dev.and_then(|d| d.get("label"))) || truthy(dev.and_then(|d| d.get("deviceId")))
        }
        _ => false,
    };
    if dev_ok {
        return dev.cloned().unwrap();
    }
    let id_truthy = truthy(prefs.get(id_key));
    let label_truthy = truthy(prefs.get(label_key));
    if id_truthy || label_truthy {
        // Legacy flat fields (input: id+label; output: label only).
        if kind == 0 {
            return json!({
                "deviceId": prefs.get("inputDeviceId").and_then(|v| v.as_str()).unwrap_or(""),
                "label": prefs.get("inputLabel").and_then(|v| v.as_str()).unwrap_or(""),
                "groupId": "",
            });
        }
        return json!({
            "deviceId": "",
            "label": prefs.get("outputLabel").and_then(|v| v.as_str()).unwrap_or(""),
            "groupId": "",
        });
    }
    Value::Null
}

#[cfg_attr(feature = "ffi", no_mangle)]
pub extern "C" fn live_saved_identity_json(
    prefs_ptr: usize,
    prefs_len: i32,
    kind: i32,
    out_ptr: usize,
    out_cap: i32,
) -> i32 {
    let Some(prefs) = super::json_from_bytes(prefs_ptr, prefs_len) else {
        return -1;
    };
    let v = saved_identity(&prefs, kind);
    super::write_text_out(&v.to_string(), out_ptr, out_cap)
}

// ---------------------------------------------------------------------------
// matchLiveDevice: returns index into the kind-filtered list, or -1.
// Malformed input -> -2 (JS wrapper falls back to its mirror).
// ---------------------------------------------------------------------------

pub fn match_device_index(devices: &[Value], kind: &str, saved: &Value) -> i32 {
    let list: Vec<&Value> = devices
        .iter()
        .filter(|d| d.get("kind").and_then(|v| v.as_str()) == Some(kind))
        .collect();
    let label = str_field(saved, "label");
    let group = str_field(saved, "groupId");
    let device_id = str_field(saved, "deviceId");
    let find = |pred: &dyn Fn(&Value) -> bool| -> i32 {
        list.iter()
            .position(|d| pred(d))
            .map(|i| i as i32)
            .unwrap_or(-1)
    };
    if !label.map(|s| !s.is_empty()).unwrap_or(false) && !group.map(|s| !s.is_empty()).unwrap_or(false)
        && !device_id.map(|s| !s.is_empty()).unwrap_or(false)
    {
        // JS still runs the find chain with falsy saved fields (all
        // predicates short-circuit false) -> null. Same result -1.
    }
    let hit = find(&|d: &Value| {
        !label.map(|s| s.is_empty()).unwrap_or(true)
            && str_field(d, "label") == label
            && !group.map(|s| s.is_empty()).unwrap_or(true)
            && str_field(d, "groupId") == group
    });
    if hit >= 0 {
        return hit;
    }
    let hit = find(&|d: &Value| {
        !device_id.map(|s| s.is_empty()).unwrap_or(true) && str_field(d, "deviceId") == device_id
    });
    if hit >= 0 {
        return hit;
    }
    find(&|d: &Value| {
        !label.map(|s| s.is_empty()).unwrap_or(true) && str_field(d, "label") == label
    })
}

#[cfg_attr(feature = "ffi", no_mangle)]
pub extern "C" fn live_match_device(
    devices_ptr: usize,
    devices_len: i32,
    kind_ptr: usize,
    kind_len: i32,
    saved_ptr: usize,
    saved_len: i32,
) -> i32 {
    let (Some(devices), Some(saved)) = (
        super::json_from_bytes(devices_ptr, devices_len),
        super::json_from_bytes(saved_ptr, saved_len),
    ) else {
        return -2;
    };
    let (Some(arr), Some(saved_obj)) = (devices.as_array(), saved.as_object()) else {
        return -2;
    };
    let _ = saved_obj;
    let kind_raw = unsafe { super::sl_u8_c(kind_ptr, super::n32(kind_len)) };
    let kind = String::from_utf8_lossy(kind_raw);
    if !saved.is_object() {
        return -2;
    }
    match_device_index(arr, &kind, &saved)
}

// ---------------------------------------------------------------------------
// Restart backoff (scheduleLiveRestart): attempt is post-increment.
// ---------------------------------------------------------------------------

pub fn restart_delay_ms(attempt: i32) -> i32 {
    let delay = (800.0f64 * 1.6f64.powi(attempt - 1)).min(5000.0);
    (delay + 0.5).floor() as i32
}

#[cfg_attr(feature = "ffi", no_mangle)]
pub extern "C" fn live_restart_delay_ms(attempt: i32) -> i32 {
    restart_delay_ms(attempt)
}

// ---------------------------------------------------------------------------
// Flow probe classification (probeFlow). state_code: 0 running,
// 1 suspended, 2 interrupted, 3 closed, 4 other. (JS idle-pass accepts
// running|suspended only — interrupted fails, hence the split.)
// cdt NaN = unavailable. Returns: 0 fail, 1 ok, 2 needs extension, 3 idle-pass.
// ---------------------------------------------------------------------------

pub const PROBE_FAIL: i32 = 0;
pub const PROBE_OK: i32 = 1;
pub const PROBE_EXTEND: i32 = 2;
pub const PROBE_IDLE_PASS: i32 = 3;

pub fn probe_classify(
    state_code: i32,
    dt: f64,
    cdt: f64,
    has_cdt: bool,
    wait_ms: f64,
    should_flow: bool,
) -> i32 {
    if !should_flow {
        return if state_code == 0 || state_code == 1 {
            PROBE_IDLE_PASS
        } else {
            PROBE_FAIL
        };
    }
    let min_dt = (0.03f64).max((wait_ms / 1000.0) * 0.5);
    let window_ok = state_code == 0 && dt > min_dt && (!has_cdt || cdt > min_dt * 0.5);
    if window_ok {
        PROBE_OK
    } else if state_code == 0 && dt > 0.03 {
        PROBE_EXTEND
    } else {
        PROBE_FAIL
    }
}

#[cfg_attr(feature = "ffi", no_mangle)]
pub extern "C" fn live_probe_classify(
    state_code: i32,
    dt: f64,
    cdt: f64,
    has_cdt: i32,
    wait_ms: f64,
    should_flow: i32,
) -> i32 {
    probe_classify(state_code, dt, cdt, has_cdt != 0, wait_ms, should_flow != 0)
}

// ---------------------------------------------------------------------------
// recoveryStillNeeded decision (probe result supplied by JS when the
// rebind branch is reached; probe_ok ignored otherwise).
// state_code: 0 running, 1 suspended/interrupted, 2 closed/other.
// ---------------------------------------------------------------------------

pub fn recovery_needed(
    should_flow: bool,
    state_code: i32,
    auto_suspended: bool,
    target_nonempty: bool,
    sink_mismatch: bool,
    sink_needs_rebind: bool,
    probe_ok: bool,
) -> bool {
    if state_code == 2 {
        return false;
    }
    if should_flow && state_code != 0 && !auto_suspended {
        return true;
    }
    if target_nonempty && sink_mismatch {
        return true;
    }
    if sink_needs_rebind {
        return !probe_ok;
    }
    false
}

#[cfg_attr(feature = "ffi", no_mangle)]
pub extern "C" fn live_recovery_needed(
    should_flow: i32,
    state_code: i32,
    auto_suspended: i32,
    target_nonempty: i32,
    sink_mismatch: i32,
    sink_needs_rebind: i32,
    probe_ok: i32,
) -> i32 {
    if recovery_needed(
        should_flow != 0,
        state_code,
        auto_suspended != 0,
        target_nonempty != 0,
        sink_mismatch != 0,
        sink_needs_rebind != 0,
        probe_ok != 0,
    ) {
        1
    } else {
        0
    }
}

// ---------------------------------------------------------------------------
// Output settle wait (waitForOutputSettle): ms to sleep before binding.
// ---------------------------------------------------------------------------

pub fn settle_wait_ms(appeared_ts: f64, now_ms: f64) -> f64 {
    (1200.0 - (now_ms - appeared_ts)).clamp(0.0, 2000.0)
}

#[cfg_attr(feature = "ffi", no_mangle)]
pub extern "C" fn live_settle_wait_ms(appeared_ts: f64, now_ms: f64) -> f64 {
    settle_wait_ms(appeared_ts, now_ms)
}

// ---------------------------------------------------------------------------
// Tiered meter fps (effectiveLiveMeterFps) + meter gap (audio-engine tick).
// charging_plus1: -1 = no battery object, 0 = discharging, 1 = charging.
// ---------------------------------------------------------------------------

pub fn effective_meter_fps(pref_raw: &str, power_saver: bool, charging_plus1: i32) -> i32 {
    let mut fps = js_parse_int_10(pref_raw).unwrap_or(-1);
    if !matches!(fps, 60 | 30 | 20 | 15 | 10 | 5) {
        fps = 10;
    }
    if power_saver && charging_plus1 == 0 {
        fps = fps.min(5);
    }
    fps as i32
}

#[cfg_attr(feature = "ffi", no_mangle)]
pub extern "C" fn live_effective_meter_fps(
    pref_ptr: usize,
    pref_len: i32,
    power_saver: i32,
    charging_plus1: i32,
) -> i32 {
    let raw = unsafe { super::sl_u8_c(pref_ptr, super::n32(pref_len)) };
    let text = String::from_utf8_lossy(raw);
    effective_meter_fps(&text, power_saver != 0, charging_plus1)
}

/// `background`: the tab is hidden or the window not in use. Meters nobody works
/// with still move, twice a second; every frame costs as much as 10 ms of audio.
pub fn meter_gap_ms(fps_setting: i32, background: bool, silent_long: bool) -> f64 {
    let gap = if fps_setting != 0 {
        1000.0 / fps_setting as f64
    } else {
        100.0
    };
    if background {
        gap.max(500.0)
    } else if silent_long {
        gap.max(100.0)
    } else {
        gap
    }
}

#[cfg_attr(feature = "ffi", no_mangle)]
pub extern "C" fn live_meter_gap_ms(fps_setting: i32, background: i32, silent_long: i32) -> f64 {
    meter_gap_ms(fps_setting, background != 0, silent_long != 0)
}

// ---------------------------------------------------------------------------
// AudioContext prefs (readLiveCtxPrefs, js/audio-engine.js): parse the
// persisted settings JSON. Returns [sampleRate, latencyHintCode] via
// out i32[2]; hint codes: 0 interactive, 1 playback, 2 balanced, 3 default.
// ---------------------------------------------------------------------------

pub fn ctx_prefs(settings: Option<&Value>) -> (i32, i32) {
    let controls = settings.and_then(|s| s.get("controls"));
    let sr_raw = controls
        .and_then(|c| c.get("liveCtxSampleRateSelect"))
        .and_then(|c| c.get("v"));
    let sr = match sr_raw {
        Some(Value::Number(n)) => n.as_f64().map(|x| x as i64),
        Some(Value::String(s)) => js_parse_int_10(s),
        _ => None,
    };
    let sample_rate = match sr {
        Some(44100) => 44100,
        Some(96000) => 96000,
        _ => 48000,
    };
    let hint = controls
        .and_then(|c| c.get("liveLatencyHintSelect"))
        .and_then(|c| c.get("v"))
        .and_then(|v| v.as_str())
        .unwrap_or("");
    let code = match hint {
        "playback" => 1,
        "balanced" => 2,
        "default" => 3,
        _ => 0,
    };
    (sample_rate, code)
}

#[cfg_attr(feature = "ffi", no_mangle)]
pub extern "C" fn live_ctx_prefs(
    settings_ptr: usize,
    settings_len: i32,
    out_ptr: usize,
) -> i32 {
    if out_ptr == 0 {
        return 0;
    }
    let settings = super::json_from_bytes(settings_ptr, settings_len);
    let (sr, hint) = ctx_prefs(settings.as_ref());
    let out = unsafe { core::slice::from_raw_parts_mut(out_ptr as *mut i32, 2) };
    out[0] = sr;
    out[1] = hint;
    1
}

// ---------------------------------------------------------------------------
// getUserMedia constraints (startLiveInput): APM off, 2ch, ideal rate.
// ---------------------------------------------------------------------------

pub fn gum_constraints(device_id: Option<&str>, sample_rate: i32) -> Value {
    let device_id_value = match device_id {
        Some(d) if !d.is_empty() => json!({ "exact": d }),
        _ => Value::Null,
    };
    json!({
        "deviceId": device_id_value,
        "echoCancellation": false,
        "noiseSuppression": false,
        "autoGainControl": false,
        "channelCount": 2,
        "sampleRate": { "ideal": sample_rate },
    })
}

#[cfg_attr(feature = "ffi", no_mangle)]
pub extern "C" fn live_gum_constraints_json(
    device_ptr: usize,
    device_len: i32,
    has_device: i32,
    sample_rate: i32,
    out_ptr: usize,
    out_cap: i32,
) -> i32 {
    let device = if has_device != 0 {
        let raw = unsafe { super::sl_u8_c(device_ptr, super::n32(device_len)) };
        Some(String::from_utf8_lossy(raw).into_owned())
    } else {
        None
    };
    let v = gum_constraints(device.as_deref(), sample_rate);
    super::write_text_out(&v.to_string(), out_ptr, out_cap)
}

// ---------------------------------------------------------------------------
// Gates: auto-start after reload, Wake Lock want.
// ---------------------------------------------------------------------------

pub fn auto_start_allowed(live_was_active: bool, saved_is_mushra: bool, ui_is_mushra: bool) -> bool {
    live_was_active && !saved_is_mushra && !ui_is_mushra
}

#[cfg_attr(feature = "ffi", no_mangle)]
pub extern "C" fn live_auto_start(was_active: i32, saved_mushra: i32, ui_mushra: i32) -> i32 {
    if auto_start_allowed(was_active != 0, saved_mushra != 0, ui_mushra != 0) {
        1
    } else {
        0
    }
}

#[cfg_attr(feature = "ffi", no_mangle)]
pub extern "C" fn live_wake_lock_want(keep_awake_pref: i32, live_active: i32) -> i32 {
    if keep_awake_pref != 0 && live_active != 0 {
        1
    } else {
        0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn identities_legacy_and_modern() {
        let modern = json!({ "inputDevice": { "deviceId": "d1", "label": "BlackHole", "groupId": "g" } });
        assert_eq!(saved_identity(&modern, 0)["deviceId"], json!("d1"));
        let legacy = json!({ "inputDeviceId": "d2", "inputLabel": "Mic" });
        let v = saved_identity(&legacy, 0);
        assert_eq!(v["label"], json!("Mic"));
        assert_eq!(v["groupId"], json!(""));
        assert_eq!(saved_identity(&json!({}), 0), Value::Null);
        let out_legacy = json!({ "outputLabel": "DAC" });
        assert_eq!(saved_identity(&out_legacy, 1)["label"], json!("DAC"));
        // Modern object without label/deviceId falls through to legacy/null.
        let empty_dev = json!({ "inputDevice": { "label": "" } });
        assert_eq!(saved_identity(&empty_dev, 0), Value::Null);
    }

    #[test]
    fn device_match_priority() {
        let devices = json!([
            { "kind": "audioinput", "label": "Mic", "deviceId": "a", "groupId": "g1" },
            { "kind": "audioinput", "label": "Mic", "deviceId": "b", "groupId": "g2" },
            { "kind": "audiooutput", "label": "Mic", "deviceId": "c", "groupId": "g1" },
        ]);
        let arr = devices.as_array().unwrap();
        let by_group = json!({ "label": "Mic", "groupId": "g2", "deviceId": "a" });
        assert_eq!(match_device_index(arr, "audioinput", &by_group), 1);
        let by_id = json!({ "label": "Other", "groupId": "", "deviceId": "a" });
        assert_eq!(match_device_index(arr, "audioinput", &by_id), 0);
        let by_label = json!({ "label": "Mic", "groupId": "", "deviceId": "" });
        assert_eq!(match_device_index(arr, "audioinput", &by_label), 0);
        assert_eq!(match_device_index(arr, "audioinput", &json!({ "label": "X" })), -1);
    }

    #[test]
    fn backoff_and_settle() {
        assert_eq!(restart_delay_ms(1), 800);
        assert_eq!(restart_delay_ms(2), 1280);
        assert_eq!(restart_delay_ms(3), 2048);
        assert_eq!(restart_delay_ms(20), 5000);
        assert_eq!(settle_wait_ms(1000.0, 1000.0), 1200.0);
        assert_eq!(settle_wait_ms(1000.0, 1600.0), 600.0);
        assert_eq!(settle_wait_ms(1000.0, 99999.0), 0.0);
    }

    #[test]
    fn probe_and_recovery() {
        assert_eq!(probe_classify(0, 0.29, 0.29, true, 300.0, true), PROBE_OK);
        assert_eq!(probe_classify(0, 0.061, 0.061, true, 300.0, true), PROBE_EXTEND);
        assert_eq!(probe_classify(0, 0.01, 0.01, true, 300.0, true), PROBE_FAIL);
        assert_eq!(probe_classify(1, 0.0, f64::NAN, false, 300.0, false), PROBE_IDLE_PASS);
        assert_eq!(probe_classify(2, 0.0, f64::NAN, false, 300.0, false), PROBE_FAIL);
        assert!(recovery_needed(true, 1, false, false, false, false, false));
        assert!(!recovery_needed(true, 1, true, false, false, false, false));
        assert!(recovery_needed(false, 0, false, true, true, false, false));
        assert!(!recovery_needed(false, 0, false, false, false, true, true));
        assert!(recovery_needed(false, 0, false, false, false, true, false));
        assert!(!recovery_needed(false, 2, false, true, true, true, false));
    }

    #[test]
    fn fps_and_ctx_prefs() {
        assert_eq!(effective_meter_fps("60", false, -1), 60);
        assert_eq!(effective_meter_fps("10", true, 0), 5);
        assert_eq!(effective_meter_fps("60", true, 0), 5);
        assert_eq!(effective_meter_fps("60", true, 1), 60);
        assert_eq!(effective_meter_fps("junk", false, -1), 10);
        assert_eq!(effective_meter_fps("30abc", false, -1), 30);
        assert_eq!(meter_gap_ms(30, false, false), 1000.0 / 30.0);
        assert_eq!(meter_gap_ms(0, false, false), 100.0);
        assert_eq!(meter_gap_ms(60, true, false), 500.0);
        assert_eq!(meter_gap_ms(60, false, true), 100.0);
        assert_eq!(ctx_prefs(None), (48000, 0));
        let s = json!({ "controls": {
            "liveCtxSampleRateSelect": { "v": "96000" },
            "liveLatencyHintSelect": { "v": "playback" },
        } });
        assert_eq!(ctx_prefs(Some(&s)), (96000, 1));
        let bad = json!({ "controls": { "liveCtxSampleRateSelect": { "v": "12345" } } });
        assert_eq!(ctx_prefs(Some(&bad)), (48000, 0));
    }
}
