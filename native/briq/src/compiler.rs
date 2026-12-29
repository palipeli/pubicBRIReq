//! Chain-v1 document -> briq program compiler.
//!
//! Mirrors js/briq-program.js `compileBriqProgram` field-for-field
//! (parameter ranges replicate the reference engine's packers so kernels
//! receive identical values). Input is the JSON-serialized chain doc;
//! output is the flat program bytes plus op/param metadata in the exact
//! layout the JS compiler produced (header u32s, 8-word op records,
//! f64 params) — gated byte-identical by tests/briq.mjs goldens.

use serde_json::Value;

const MAGIC: u32 = 0x4554_4331; // "ETC1"
const VERSION: u32 = 1;
const MAX_FRAMES: u32 = 2048;

const OP_VOLUME: u32 = 0;
const OP_BALANCE: u32 = 1;
const OP_BLEND: u32 = 2;
const OP_TILT: u32 = 3;
const OP_PEQ: u32 = 4;
const OP_CROSSFEED: u32 = 5;
const OP_IR: u32 = 6;
const OP_MATRIX: u32 = 7;
const OP_MUTE: u32 = 8;
const OP_POLARITY: u32 = 9;
const OP_DELAY: u32 = 10;
const OP_TIME_ALIGN: u32 = 11;
const OP_LIMITER: u32 = 14;

const PEQ_TYPE_INDEX: [&str; 8] = ["pk", "lp", "hp", "ls", "hs", "bp", "no", "ap"];

pub struct Compiled {
    pub bytes: Vec<u8>,
    /// (kind, channel_spec, param_ofs, param_count) per op.
    pub ops: Vec<[u32; 4]>,
    pub params: Vec<f64>,
}

fn num(v: Option<&Value>, d: f64) -> f64 {
    // JS: typeof v === "number" && isFinite(v) ? v : d
    match v {
        Some(Value::Number(n)) => match n.as_f64() {
            Some(x) if x.is_finite() => x,
            _ => d,
        },
        _ => d,
    }
}

fn clamp(v: f64, lo: f64, hi: f64) -> f64 {
    if v < lo {
        lo
    } else if v > hi {
        hi
    } else {
        v
    }
}

fn channel_spec(ch: Option<&Value>) -> i32 {
    match ch {
        Some(Value::String(s)) => {
            if s == "left" {
                0
            } else if s == "right" {
                1
            } else if let Some(rest) = s.strip_prefix("pair") {
                match rest.parse::<i32>() {
                    Ok(n) if !rest.is_empty() && rest.bytes().all(|b| b.is_ascii_digit()) => 16 + n,
                    _ => -2,
                }
            } else {
                -2
            }
        }
        Some(Value::Number(n)) => match n.as_i64() {
            Some(i) => i as i32,
            None => -2,
        },
        _ => -2,
    }
}

/// JS truthiness of a JSON value (for enabled/swap/convolutionRate).
fn js_truthy(v: Option<&Value>) -> bool {
    match v {
        None | Some(Value::Null) | Some(Value::Bool(false)) => false,
        Some(Value::Number(n)) => n.as_f64().map(|x| x != 0.0).unwrap_or(false),
        Some(Value::String(s)) => !s.is_empty(),
        Some(_) => true,
    }
}

fn peq_type_index(type_name: Option<&str>) -> u32 {
    let t = type_name.unwrap_or("");
    let short = match t {
        "peaking" => "pk",
        "lowPass" => "lp",
        "highPass" => "hp",
        "lowShelf" => "ls",
        "highShelf" => "hs",
        "bandPass" => "bp",
        "notch" => "no",
        "allPass" => "ap",
        other => {
            if other.is_empty() {
                "pk"
            } else {
                other
            }
        }
    };
    PEQ_TYPE_INDEX.iter().position(|&x| x == short).map(|i| i as u32).unwrap_or(0)
}

fn peq_bands(p: &Value, bands: usize, out: &mut Vec<f64>) {
    let get_arr = |key: &str| -> Option<&Vec<Value>> { p.get(key).and_then(Value::as_array) };
    out.push(clamp(num(p.get("masterGain"), 0.0), -20.0, 20.0));
    let freqs = get_arr("frequencies");
    let gains = get_arr("gains");
    let qs = get_arr("qValues");
    let enabled = get_arr("enabledBands");
    let types = get_arr("filterTypes");
    for i in 0..bands {
        let f = freqs.and_then(|a| a.get(i));
        let g = gains.and_then(|a| a.get(i));
        let q = qs.and_then(|a| a.get(i));
        let e = enabled.and_then(|a| a.get(i));
        let tname = match types {
            Some(a) => a.get(i).and_then(Value::as_str),
            None => Some("peaking"),
        };
        out.push(clamp(num(f, 1000.0), 20.0, 20000.0));
        out.push(clamp(num(g, 0.0), -20.0, 20.0));
        out.push(clamp(num(q, 1.0), 0.1, 10.0));
        out.push(peq_type_index(tname) as f64);
        out.push(if js_truthy(e) { 1.0 } else { 0.0 });
    }
}

/// Compiles a Chain-v1 JSON document. Returns None exactly where the JS
/// compiler returns null. `topology_in` < 0 means "derive from irChannels"
/// (the JS default); sample_rate defaults/fallbacks mirror num() calls.
pub fn compile_program(
    doc_json: &[u8],
    sample_rate: f64,
    ir_channels: i32,
    ir_frames: i32,
    topology_in: i32,
) -> Option<Compiled> {
    let doc: Value = serde_json::from_slice(doc_json).ok()?;
    let chain = doc.get("chain")?.as_array()?;
    let sr = if sample_rate.is_finite() { sample_rate } else { 48000.0 };
    let mut topology: i32 = if topology_in < 0 {
        if ir_channels == 4 {
            3
        } else if ir_channels == 2 {
            2
        } else {
            1
        }
    } else {
        topology_in
    };
    let mut ops: Vec<[u32; 4]> = Vec::new();
    let mut params: Vec<f64> = Vec::new();
    let mut ir_present = false;
    let mut latency: u32 = 0;

    macro_rules! push_op {
        ($kind:expr, $ch:expr, $values:expr) => {{
            let param_ofs = params.len() as u32;
            let vals: Vec<f64> = $values;
            let count = vals.len() as u32;
            params.extend(vals);
            ops.push([$kind, $ch as u32, param_ofs, count]);
        }};
    }

    for fx in chain {
        if !fx.is_object() {
            continue;
        }
        if fx.get("enabled") == Some(&Value::Bool(false)) {
            continue;
        }
        let empty = Value::Object(Default::default());
        let p = fx.get("parameters").unwrap_or(&empty);
        let ch = channel_spec(fx.get("channel"));
        match fx.get("type").and_then(Value::as_str) {
            Some("Volume") => push_op!(OP_VOLUME, ch, vec![clamp(num(p.get("volume"), 0.0), -60.0, 24.0)]),
            Some("StereoBalance") => push_op!(OP_BALANCE, ch, vec![clamp(num(p.get("balance"), 0.0), -1.0, 1.0)]),
            Some("StereoBlend") => push_op!(OP_BLEND, ch, vec![clamp(num(p.get("stereo"), 60.0), -200.0, 200.0)]),
            Some("TiltEQ") => {
                let pivot = num(p.get("pivotFrequency"), 1002.2472422902518);
                let ln_pivot = if pivot > 0.0 { pivot.ln() } else { f64::NEG_INFINITY };
                push_op!(OP_TILT, ch, vec![
                    clamp(ln_pivot, 3.0, 9.9),
                    clamp(num(p.get("slope"), 0.0), -12.0, 12.0),
                ]);
            }
            Some("FifteenBandPEQ") => {
                let mut vals = Vec::with_capacity(1 + 15 * 5);
                peq_bands(p, 15, &mut vals);
                push_op!(OP_PEQ, ch, vals);
            }
            Some("CrossfeedFilter") => push_op!(OP_CROSSFEED, ch, vec![
                clamp(num(p.get("level"), -6.0), -60.0, 0.0),
                clamp(num(p.get("delay"), 0.3), 0.0, 1.0),
                clamp(num(p.get("lowPassFrequency"), 700.0), 100.0, 20000.0),
            ]),
            Some("MSMatrix") => {
                let mode1 = matches!(p.get("mode"), Some(Value::Number(n)) if n.as_f64() == Some(1.0))
                    || matches!(p.get("mode"), Some(Value::String(s)) if s == "1");
                let swap = js_truthy(p.get("swap"));
                push_op!(OP_MATRIX, ch, vec![
                    if mode1 { 1.0 } else { 0.0 },
                    if swap { 1.0 } else { 0.0 },
                    clamp(num(p.get("midGain"), 0.0), -18.0, 18.0),
                    clamp(num(p.get("sideGain"), 0.0), -18.0, 18.0),
                ]);
            }
            Some("Mute") => push_op!(OP_MUTE, ch, Vec::new()),
            Some("PolarityInversion") => push_op!(OP_POLARITY, ch, Vec::new()),
            Some("TimeAlignment") => push_op!(OP_TIME_ALIGN, ch, vec![clamp(num(p.get("delay"), 0.0), 0.0, 500.0)]),
            Some("Limiter") => push_op!(OP_LIMITER, ch, vec![
                clamp(num(p.get("threshold"), -0.5), -100.0, 0.0),
                clamp(num(p.get("ratio"), 20.0), 1.0, 20.0),
                clamp(num(p.get("attack"), 0.001), 0.0, 1.0),
                clamp(num(p.get("release"), 0.06), 0.0, 1.0),
            ]),
            Some("IRReverb") => {
                let cm = p.get("channelMode").and_then(Value::as_str).unwrap_or("automatic");
                if cm == "matrix" {
                    return None;
                }
                if let Some(cr) = p.get("convolutionRate") {
                    if js_truthy(Some(cr)) && cr.as_str() != Some("full") {
                        return None;
                    }
                }
                topology = match cm {
                    "mono" => 1,
                    "independent" => 2,
                    "trueStereo" => 3,
                    _ => {
                        if ir_channels >= 4 {
                            3
                        } else if ir_channels == 2 {
                            2
                        } else {
                            1
                        }
                    }
                };
                let lt_val = num(p.get("latency"), f64::NAN);
                let lt: u32 = if [0.0, 128.0, 256.0, 512.0, 1024.0].contains(&lt_val) {
                    lt_val as u32
                } else {
                    128
                };
                latency = lt;
                let wet_db = clamp(num(p.get("wetLevel"), -15.0), -96.0, 12.0);
                let dry_db = if p.get("dryEnabled") == Some(&Value::Bool(false)) {
                    f64::NAN
                } else {
                    clamp(num(p.get("dryLevel"), 0.0), -96.0, 12.0)
                };
                let pre_samples = clamp(num(p.get("preDelay"), 0.0), 0.0, 500.0) * sr / 1000.0;
                push_op!(OP_IR, ch, vec![wet_db, dry_db, pre_samples]);
                ir_present = true;
            }
            _ => return None,
        }
    }

    let header: [u32; 12] = [
        MAGIC,
        VERSION,
        MAX_FRAMES,
        ops.len() as u32,
        params.len() as u32,
        if ir_present { 1 } else { 0 },
        if ir_present { ir_channels as u32 } else { 0 },
        if ir_present { ir_frames as u32 } else { 0 },
        latency,
        (sr as f32).to_bits(),
        if ir_present { topology as u32 } else { 0 },
        0,
    ];
    let mut bytes = Vec::with_capacity(header.len() * 4 + ops.len() * 32 + params.len() * 8);
    for w in header {
        bytes.extend_from_slice(&w.to_le_bytes());
    }
    for op in &ops {
        bytes.extend_from_slice(&op[0].to_le_bytes());
        bytes.extend_from_slice(&op[1].to_le_bytes());
        bytes.extend_from_slice(&op[2].to_le_bytes());
        bytes.extend_from_slice(&op[3].to_le_bytes());
        for _ in 0..4 {
            bytes.extend_from_slice(&0u32.to_le_bytes());
        }
    }
    for v in &params {
        bytes.extend_from_slice(&v.to_le_bytes());
    }
    Some(Compiled { bytes, ops, params })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compiles_empty_chain() {
        let c = compile_program(br#"{"version":1,"chain":[]}"#, 48000.0, 0, 0, -1).unwrap();
        assert_eq!(c.ops.len(), 0);
        assert_eq!(c.bytes.len(), 48);
    }

    #[test]
    fn rejects_unknown_fx() {
        assert!(compile_program(br#"{"chain":[{"type":"Bogus"}]}"#, 48000.0, 0, 0, -1).is_none());
        assert!(compile_program(b"not json", 48000.0, 0, 0, -1).is_none());
    }

    #[test]
    fn volume_clamps() {
        let c = compile_program(
            br#"{"chain":[{"id":"s0","type":"Volume","channel":"all","parameters":{"volume":100}}]}"#,
            48000.0, 0, 0, -1,
        )
        .unwrap();
        assert_eq!(c.params, vec![24.0]);
    }
}
