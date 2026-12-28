//! R2 Main Corrections pure helpers from `js/main-corrections.js` +
//! `findMainCorrectionsRange` (js/peq-workbench.js): section-range
//! finding, stereo slot partitioning (locked/mutable/free + clamped
//! broad bands), consolidation band collection, and the
//! consolidated-write rounding/packing plan. The optimizer descents
//! themselves already run in ash-core (`fit_eval_bands` / `fit_optimize`
//! / `fit_refit`); the DOM/toast/recalculateAll sides stay JS-side.
//! Oracle: `tests/r2-oracle.mjs`.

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

/// JS `Number(x) || def` (0 and NaN fall through).
fn num_or(v: Option<&Value>, def: f64) -> f64 {
    let n = match v {
        Some(Value::Number(n)) => n.as_f64().unwrap_or(f64::NAN),
        Some(Value::String(s)) => s.trim().parse::<f64>().unwrap_or(f64::NAN),
        Some(Value::Bool(b)) => {
            if *b {
                1.0
            } else {
                0.0
            }
        }
        _ => f64::NAN,
    };
    if n == 0.0 || n.is_nan() {
        def
    } else {
        n
    }
}

/// JS Math.round (ties toward +inf), matching js_round in ash-core.
fn js_round(x: f64) -> f64 {
    (x + 0.5).floor()
}

fn json_num(x: f64) -> Value {
    if x.fract() == 0.0 && x.abs() < 9.0e15 {
        json!(x as i64)
    } else {
        json!(x)
    }
}

fn stage_name(s: &Value) -> &str {
    s.get("name").and_then(|v| v.as_str()).unwrap_or("")
}

fn is_stereo_peq(s: &Value) -> bool {
    (stage_name(s) == "15Band PEQ" || stage_name(s) == "PEQ")
        && s.get("channel").and_then(|v| v.as_str()) != Some("L")
        && s.get("channel").and_then(|v| v.as_str()) != Some("R")
}

// ---------------------------------------------------------------------------
// findMainCorrectionsRange
// ---------------------------------------------------------------------------

pub fn is_main_corrections_section(stage: &Value) -> bool {
    if stage_name(stage) != "Section" {
        return false;
    }
    let title = stage
        .get("parameters")
        .and_then(|p| p.get("cm"))
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim()
        .to_lowercase();
    title == "main corrections" || title == "main correction"
}

/// Returns {"sectionIdx","startIdx","endIdx"} or null.
pub fn find_main_corrections_range(pipeline: &[Value]) -> Value {
    let Some(section_idx) = pipeline.iter().position(is_main_corrections_section) else {
        return Value::Null;
    };
    let mut end_idx = pipeline.len();
    for i in (section_idx + 1)..pipeline.len() {
        if stage_name(&pipeline[i]) == "Section" {
            end_idx = i;
            break;
        }
    }
    json!({
        "sectionIdx": section_idx,
        "startIdx": section_idx + 1,
        "endIdx": end_idx,
    })
}

#[cfg_attr(feature = "ffi", no_mangle)]
pub extern "C" fn corrections_range_json(
    pipe_ptr: usize,
    pipe_len: i32,
    out_ptr: usize,
    out_cap: i32,
) -> i32 {
    let Some(pipe) = super::json_from_bytes(pipe_ptr, pipe_len) else {
        return -1;
    };
    let Some(arr) = pipe.as_array() else {
        return super::write_text_out("null", out_ptr, out_cap);
    };
    let v = find_main_corrections_range(arr);
    super::write_text_out(&v.to_string(), out_ptr, out_cap)
}

/// Stereo PEQ stage indices inside [start, end) (helper of both JS flows).
pub fn stereo_peq_indices(pipeline: &[Value], start: usize, end: usize) -> Vec<usize> {
    (start..end.min(pipeline.len()))
        .filter(|&i| is_stereo_peq(&pipeline[i]))
        .collect()
}

// ---------------------------------------------------------------------------
// Streamline slot partition (lines 44-75 of streamlineMainCorrectionsToBounds).
// ---------------------------------------------------------------------------

pub fn partition_slots(pipeline: &[Value], indices: &[usize]) -> Value {
    let mut locked = 0usize;
    let mut mutable: Vec<Value> = Vec::new();
    let mut free: Vec<Value> = Vec::new();
    let mut broad: Vec<Value> = Vec::new();
    for &s_idx in indices {
        let Some(stage) = pipeline.get(s_idx) else {
            continue;
        };
        let empty = json!({});
        let p = stage.get("parameters").unwrap_or(&empty);
        for b in 0..15 {
            let enabled = truthy(p.get(format!("e{b}")));
            let ftype = p
                .get(format!("t{b}"))
                .and_then(|v| v.as_str())
                .filter(|s| !s.is_empty())
                .unwrap_or("pk")
                .to_lowercase();
            let freq = num_or(p.get(format!("f{b}")), 1000.0);
            let gain = num_or(p.get(format!("g{b}")), 0.0);
            let q = num_or(p.get(format!("q{b}")), 1.0);
            let high_freq_specific = freq >= 4000.0 || (freq >= 2000.0 && gain.abs() >= 6.0);
            if !enabled {
                free.push(json!({ "stageIdx": s_idx, "bandIdx": b }));
            } else if q > 3.0 || high_freq_specific || super::parsers::is_non_gain_type(&ftype) {
                locked += 1;
            } else {
                mutable.push(json!({ "stageIdx": s_idx, "bandIdx": b }));
                broad.push(json!({
                    "t": if ftype == "ls" || ftype == "hs" { ftype.as_str() } else { "pk" },
                    "f": freq.clamp(20.0, 6000.0),
                    "g": gain.clamp(-18.0, 18.0),
                    "q": q.clamp(0.5, 2.5),
                }));
            }
        }
    }
    json!({
        "lockedCount": locked,
        "mutableSlots": mutable,
        "freeSlots": free,
        "broadBands": broad,
    })
}

#[cfg_attr(feature = "ffi", no_mangle)]
pub extern "C" fn corrections_partition_json(
    pipe_ptr: usize,
    pipe_len: i32,
    idx_ptr: usize,
    idx_len: i32,
    out_ptr: usize,
    out_cap: i32,
) -> i32 {
    let (Some(pipe), Some(idxs)) = (
        super::json_from_bytes(pipe_ptr, pipe_len),
        super::json_from_bytes(idx_ptr, idx_len),
    ) else {
        return -1;
    };
    let (Some(parr), Some(iarr)) = (pipe.as_array(), idxs.as_array()) else {
        return -1;
    };
    let indices: Vec<usize> = iarr
        .iter()
        .filter_map(|v| v.as_u64().map(|x| x as usize).or_else(|| v.as_f64().map(|x| x as usize)))
        .collect();
    let v = partition_slots(parr, &indices);
    super::write_text_out(&v.to_string(), out_ptr, out_cap)
}

// ---------------------------------------------------------------------------
// Consolidation band collection (lines 240-256) + write plan (437-475).
// ---------------------------------------------------------------------------

pub fn collect_consolidation_bands(pipeline: &[Value], indices: &[usize]) -> Value {
    let mut gain_bands: Vec<Value> = Vec::new();
    let mut non_gain_bands: Vec<Value> = Vec::new();
    for &s_idx in indices {
        let Some(stage) = pipeline.get(s_idx) else {
            continue;
        };
        let empty = json!({});
        let p = stage.get("parameters").unwrap_or(&empty);
        for b in 0..15 {
            if !truthy(p.get(format!("e{b}"))) {
                continue;
            }
            let t = p
                .get(format!("t{b}"))
                .and_then(|v| v.as_str())
                .unwrap_or("pk")
                .to_lowercase();
            let f = num_or(p.get(format!("f{b}")), 1000.0).clamp(1.0, 24000.0);
            let g = num_or(p.get(format!("g{b}")), 0.0);
            let q = num_or(p.get(format!("q{b}")), 1.0).clamp(0.05, 40.0);
            if super::parsers::is_non_gain_type(&t) {
                non_gain_bands.push(json!({ "t": t, "f": f, "g": 0, "q": q }));
            } else if g.abs() >= 0.05 {
                gain_bands.push(json!({
                    "t": if t == "ls" || t == "hs" { t.as_str() } else { "pk" },
                    "f": f,
                    "g": g,
                    "q": q,
                }));
            }
        }
    }
    json!({ "gainBands": gain_bands, "nonGainBands": non_gain_bands })
}

#[cfg_attr(feature = "ffi", no_mangle)]
pub extern "C" fn corrections_collect_json(
    pipe_ptr: usize,
    pipe_len: i32,
    idx_ptr: usize,
    idx_len: i32,
    out_ptr: usize,
    out_cap: i32,
) -> i32 {
    let (Some(pipe), Some(idxs)) = (
        super::json_from_bytes(pipe_ptr, pipe_len),
        super::json_from_bytes(idx_ptr, idx_len),
    ) else {
        return -1;
    };
    let (Some(parr), Some(iarr)) = (pipe.as_array(), idxs.as_array()) else {
        return -1;
    };
    let indices: Vec<usize> = iarr
        .iter()
        .filter_map(|v| v.as_u64().map(|x| x as usize).or_else(|| v.as_f64().map(|x| x as usize)))
        .collect();
    let v = collect_consolidation_bands(parr, &indices);
    super::write_text_out(&v.to_string(), out_ptr, out_cap)
}

/// Stable ascending-frequency sort (JS Array#sort is stable).
pub fn sort_bands_by_freq(bands: &mut [Value]) {
    bands.sort_by(|a, b| {
        let fa = a.get("f").and_then(|v| v.as_f64()).unwrap_or(0.0);
        let fb = b.get("f").and_then(|v| v.as_f64()).unwrap_or(0.0);
        fa.partial_cmp(&fb).unwrap_or(std::cmp::Ordering::Equal)
    });
}

/// writeConsolidatedBandsToMainCorrections packing/rounding plan:
/// returns {"neededBlocks": n, "blocks": [[{e,t,f,g,q} x15], ...]} with
/// the JS rounding rules (f: <100 -> nearest 0.5 else integer; g: 2dp,
/// forced 0 for non-gain types; q: 3dp). Unused tail slots carry
/// {e:false, g:0} exactly as JS leaves them after clearing.
pub fn consolidated_write_plan(sorted_bands: &[Value]) -> Value {
    let needed_blocks = (((sorted_bands.len() as f64) / 15.0).ceil() as usize).max(1);
    let mut blocks: Vec<Value> = Vec::new();
    for blk in 0..needed_blocks {
        let mut slots: Vec<Value> = Vec::with_capacity(15);
        for b in 0..15 {
            let flat_idx = blk * 15 + b;
            if flat_idx < sorted_bands.len() {
                let band = &sorted_bands[flat_idx];
                let t = band.get("t").and_then(|v| v.as_str()).unwrap_or("pk").to_string();
                let f = band.get("f").and_then(|v| v.as_f64()).unwrap_or(1000.0);
                let g = band.get("g").and_then(|v| v.as_f64()).unwrap_or(0.0);
                let q = band.get("q").and_then(|v| v.as_f64()).unwrap_or(1.0);
                slots.push(json!({
                    "e": true,
                    "t": t,
                    "f": json_num(if f < 100.0 { js_round(f * 2.0) / 2.0 } else { js_round(f) }),
                    "g": if super::parsers::is_non_gain_type(&t) { Value::from(0) } else { json_num(js_round(g * 100.0) / 100.0) },
                    "q": json_num(js_round(q * 1000.0) / 1000.0),
                }));
            } else {
                slots.push(json!({ "e": false, "g": 0 }));
            }
        }
        blocks.push(Value::Array(slots));
    }
    json!({ "neededBlocks": needed_blocks, "blocks": blocks })
}

#[cfg_attr(feature = "ffi", no_mangle)]
pub extern "C" fn corrections_write_plan_json(
    bands_ptr: usize,
    bands_len: i32,
    out_ptr: usize,
    out_cap: i32,
) -> i32 {
    let Some(bands) = super::json_from_bytes(bands_ptr, bands_len) else {
        return -1;
    };
    let Some(arr) = bands.as_array() else {
        return -1;
    };
    let v = consolidated_write_plan(arr);
    super::write_text_out(&v.to_string(), out_ptr, out_cap)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn range_finding() {
        let pipe = json!([
            { "name": "Volume", "parameters": {} },
            { "name": "Section", "parameters": { "cm": " Main Corrections " } },
            { "name": "15Band PEQ", "parameters": {} },
            { "name": "Section", "parameters": { "cm": "Other" } },
        ]);
        let arr = pipe.as_array().unwrap();
        let r = find_main_corrections_range(arr);
        assert_eq!(r["sectionIdx"], json!(1));
        assert_eq!(r["endIdx"], json!(3));
        assert_eq!(stereo_peq_indices(arr, 2, 3), vec![2]);
    }

    #[test]
    fn partition_classifies_slots() {
        let mut stage = json!({ "name": "15Band PEQ", "parameters": { "mg": 0 } });
        crate::parsers::normalize_peq_stage(&mut stage);
        // band0: narrow (locked), band1: hp (locked), band2: broad (mutable),
        // band3: >=4kHz (locked); rest free.
        let p = stage["parameters"].as_object_mut().unwrap();
        p.insert("e0".into(), json!(true));
        p.insert("q0".into(), json!(8.0));
        p.insert("e1".into(), json!(true));
        p.insert("t1".into(), json!("hp"));
        p.insert("e2".into(), json!(true));
        p.insert("f2".into(), json!(300.0));
        p.insert("g2".into(), json!(20.0));
        p.insert("e3".into(), json!(true));
        p.insert("f3".into(), json!(8000.0));
        let pipe = json!([stage]);
        let v = partition_slots(pipe.as_array().unwrap(), &[0]);
        assert_eq!(v["lockedCount"], json!(3));
        assert_eq!(v["mutableSlots"].as_array().unwrap().len(), 1);
        assert_eq!(v["freeSlots"].as_array().unwrap().len(), 11);
        assert_eq!(v["broadBands"][0]["g"], json!(18.0)); // clamped
        assert_eq!(v["broadBands"][0]["q"], json!(1.0));
    }

    #[test]
    fn write_plan_rounding() {
        let bands = json!([
            { "t": "pk", "f": 63.3, "g": -2.345, "q": 1.2345 },
            { "t": "lp", "f": 12000.4, "g": 7.0, "q": 0.7071 },
        ]);
        let v = consolidated_write_plan(bands.as_array().unwrap());
        assert_eq!(v["neededBlocks"], json!(1));
        let slots = v["blocks"][0].as_array().unwrap();
        assert_eq!(slots[0]["f"], json!(63.5));
        // -2.345*100 is -234.50000000000003 in binary; JS Math.round -> -235.
        assert_eq!(slots[0]["g"], json!(-2.35));
        assert_eq!(slots[1]["g"], json!(0)); // non-gain forced 0
        assert_eq!(slots[1]["f"], json!(12000));
        assert_eq!(slots[2]["e"], json!(false));
    }
}
