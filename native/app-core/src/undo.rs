//! R2 undo/redo pure decisions from `js/undo-redo.js`: poll gating,
//! push coalescing, stack caps, diff labels, settings fingerprinting,
//! persisted-history blob planning (serialize ids/sizes, budget
//! eviction) and the in-memory channel-trim plan. Snapshot hashing
//! itself already lives in lib.rs (`hash128`); DOM application, timers
//! and IDB I/O stay JS-side (rexie wiring lands with the R3 takeover).
//! Oracle: `tests/r2-oracle.mjs`.

use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};

pub const UNDO_STACK_MAX: usize = 30;
pub const UNDO_COALESCE_MS: f64 = 1200.0;
pub const PERSIST_MAX_BLOB_BYTES: u64 = 64 * 1024 * 1024;
pub const PERSIST_MAX_ENTRIES: usize = 25;
pub const UNDO_INMEM_CHREF_MAX_BYTES: u64 = 8 * 1024 * 1024;

// Poll decision codes.
pub const POLL_SKIP_INACTIVE: i32 = 0;
pub const POLL_SKIP_UNCHANGED: i32 = 1;
pub const POLL_RUN_HASH: i32 = 2;

/// pollUndoState gating. `tick` is the post-increment 1 s poll counter
/// (JS increments only on the active path).
pub fn poll_decision(
    applying: bool,
    suppress: bool,
    has_last_snap: bool,
    hidden: bool,
    version: u64,
    seen_version: u64,
    tick: u64,
) -> i32 {
    if applying || suppress || !has_last_snap || hidden {
        return POLL_SKIP_INACTIVE;
    }
    if version == seen_version && tick % 5 != 0 {
        return POLL_SKIP_UNCHANGED;
    }
    POLL_RUN_HASH
}

/// Burst coalescing: returns true when a push should happen (i.e. NOT
/// coalesced into the top entry).
pub fn should_push(
    top_label: Option<&str>,
    label: &str,
    now_ms: f64,
    last_push_ms: f64,
) -> bool {
    !(top_label == Some(label) && now_ms - last_push_ms < UNDO_COALESCE_MS)
}

/// Entries to shift off the front after one push (JS shifts at most one).
pub fn stack_shift_count(len_after_push: usize) -> usize {
    if len_after_push > UNDO_STACK_MAX {
        1
    } else {
        0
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

fn val_ne(a: Option<&Value>, b: Option<&Value>) -> bool {
    match (a, b) {
        (None, None) => false,
        (Some(x), Some(y)) => x != y,
        _ => true,
    }
}

/// undoDiffLabel. Snapshots are {j, b, _chRef?}: `_chRef` stands in for
/// the JS channel-array identity (absent = the null identity both sides
/// share when no BRIR is loaded).
pub fn undo_diff_label(prev: &Value, cur: &Value) -> String {
    let pb = prev.get("b");
    let cb = cur.get("b");
    fn field<'a>(o: Option<&'a Value>, k: &str) -> Option<&'a Value> {
        o.and_then(|v| v.get(k))
    }
    if val_ne(prev.get("_chRef"), cur.get("_chRef"))
        || val_ne(field(pb, "brirFileName"), field(cb, "brirFileName"))
        || val_ne(field(pb, "brirLoaded"), field(cb, "brirLoaded"))
    {
        return if truthy(field(cb, "brirLoaded")) {
            "BRIR load / synthesis".to_string()
        } else {
            "BRIR unload".to_string()
        };
    }
    let pj = prev.get("j");
    let cj = cur.get("j");
    fn jfield<'a>(o: Option<&'a Value>, k: &str) -> Option<&'a Value> {
        o.and_then(|v| v.get(k))
    }
    if val_ne(jfield(pj, "presetFileName"), jfield(cj, "presetFileName")) {
        return "preset load".to_string();
    }
    if val_ne(jfield(pj, "preset"), jfield(cj, "preset")) {
        return "EQ / pipeline change".to_string();
    }
    if val_ne(jfield(pj, "iemLoaded"), jfield(cj, "iemLoaded"))
        || val_ne(jfield(pj, "iemLabel"), jfield(cj, "iemLabel"))
    {
        return "Headphone load".to_string();
    }
    if val_ne(jfield(pj, "apoOverlay"), jfield(cj, "apoOverlay")) {
        return "APO overlay change".to_string();
    }
    if val_ne(jfield(pj, "upmix71"), jfield(cj, "upmix71")) {
        return "Virtual 7.1 change".to_string();
    }
    if val_ne(jfield(pj, "spatial"), jfield(cj, "spatial")) {
        return "Spatial player change".to_string();
    }
    if val_ne(jfield(pj, "iemPointsL"), jfield(cj, "iemPointsL"))
        || val_ne(jfield(pj, "iemPointsR"), jfield(cj, "iemPointsR"))
    {
        return "Headphone change".to_string();
    }
    "settings change".to_string()
}

#[cfg_attr(feature = "ffi", no_mangle)]
pub extern "C" fn undo_diff_label_json(
    prev_ptr: usize,
    prev_len: i32,
    cur_ptr: usize,
    cur_len: i32,
    out_ptr: usize,
    out_cap: i32,
) -> i32 {
    let (Some(prev), Some(cur)) = (
        super::json_from_bytes(prev_ptr, prev_len),
        super::json_from_bytes(cur_ptr, cur_len),
    ) else {
        return -1;
    };
    let label = undo_diff_label(&prev, &cur);
    super::write_text_out(&label, out_ptr, out_cap)
}

#[cfg_attr(feature = "ffi", no_mangle)]
pub extern "C" fn undo_poll_decision(
    applying: i32,
    suppress: i32,
    has_last_snap: i32,
    hidden: i32,
    version: f64,
    seen_version: f64,
    tick: f64,
) -> i32 {
    poll_decision(
        applying != 0,
        suppress != 0,
        has_last_snap != 0,
        hidden != 0,
        version as u64,
        seen_version as u64,
        tick as u64,
    )
}

#[cfg_attr(feature = "ffi", no_mangle)]
pub extern "C" fn undo_should_push(
    top_label_ptr: usize,
    top_label_len: i32,
    label_ptr: usize,
    label_len: i32,
    now_ms: f64,
    last_push_ms: f64,
) -> i32 {
    let top = if top_label_ptr == 0 || top_label_len <= 0 {
        None
    } else {
        let raw = super::sl_u8_c(top_label_ptr, super::n32(top_label_len));
        Some(String::from_utf8_lossy(raw).into_owned())
    };
    let raw = super::sl_u8_c(label_ptr, super::n32(label_len));
    let label = String::from_utf8_lossy(raw);
    if should_push(top.as_deref(), &label, now_ms, last_push_ms) {
        1
    } else {
        0
    }
}

// ---------------------------------------------------------------------------
// Settings fingerprint (saveSettingsNow dedupe hash input).
// ---------------------------------------------------------------------------

pub fn settings_fingerprint(controls: &Value, listener: &Value, viewport: &Value) -> String {
    format!(
        "{}|{}|{}",
        controls.to_string(),
        listener.to_string(),
        viewport.to_string()
    )
}

// ---------------------------------------------------------------------------
// Persist planning.
// ---------------------------------------------------------------------------

/// slice(-PERSIST_MAX_ENTRIES) start index.
pub fn persist_window_start(len: usize) -> usize {
    len.saturating_sub(PERSIST_MAX_ENTRIES)
}

/// serializeSnap plan for one snapshot. Input snap:
/// {"j":..,"b":..,"_chRefId": string|null, "_chLens":[..]}.
/// `store` maps channel-set identity -> (blob id, bytes); new identities
/// allocate `b{timestamp_ms}_{seq}` exactly like JS. Returns the
/// persisted snap Value plus the store entry to write (if new).
pub fn serialize_snap_plan(
    snap: &Value,
    timestamp_ms: i64,
    seq: &mut i64,
    store: &mut HashMap<String, (String, u64)>,
) -> (Value, Option<(String, u64)>) {
    let mut brir_blob_id: Value = Value::Null;
    let mut ch_lens: Value = Value::Null;
    let mut new_entry: Option<(String, u64)> = None;
    if let Some(id) = snap.get("_chRefId").and_then(|v| v.as_str()) {
        let lens: Vec<usize> = snap
            .get("_chLens")
            .and_then(|v| v.as_array())
            .map(|a| {
                a.iter()
                    .filter_map(|x| x.as_u64().map(|n| n as usize).or_else(|| x.as_f64().map(|n| n as usize)))
                    .collect()
            })
            .unwrap_or_default();
        match store.get(id) {
            Some((blob_id, _)) => {
                brir_blob_id = json!(blob_id);
            }
            None => {
                let blob_id = format!("b{}_{}", timestamp_ms, *seq);
                *seq += 1;
                let bytes: u64 = lens.iter().map(|l| *l as u64 * 4).sum();
                store.insert(id.to_string(), (blob_id.clone(), bytes));
                new_entry = Some((blob_id.clone(), bytes));
                brir_blob_id = json!(blob_id);
            }
        }
        ch_lens = json!(lens);
    }
    let out = json!({
        "j": snap.get("j").cloned().unwrap_or_else(|| json!({})),
        "b": snap.get("b").cloned().unwrap_or_else(|| json!({})),
        "brirBlobId": brir_blob_id,
        "chLens": ch_lens,
    });
    (out, new_entry)
}

/// Budget eviction plan (persistHistory lines 507-508): given each
/// stack's blob ids (oldest first) and blob sizes, returns how many
/// oldest entries JS would shift off undo then redo.
pub fn plan_persist_eviction(
    undo_ids: &[Option<String>],
    redo_ids: &[Option<String>],
    sizes: &HashMap<String, u64>,
    current_id: Option<&str>,
) -> (usize, usize) {
    let total_used = |undo: &[Option<String>], redo: &[Option<String>]| -> u64 {
        let mut used: HashSet<&str> = HashSet::new();
        for id in undo.iter().chain(redo.iter()).flatten() {
            used.insert(id.as_str());
        }
        if let Some(c) = current_id {
            used.insert(c);
        }
        used.iter()
            .filter_map(|id| sizes.get(*id).copied())
            .sum::<u64>()
    };
    let mut u_start = 0usize;
    let mut r_start = 0usize;
    while total_used(&undo_ids[u_start..], &redo_ids[r_start..]) > PERSIST_MAX_BLOB_BYTES
        && undo_ids.len() - u_start > 1
    {
        u_start += 1;
    }
    while total_used(&undo_ids[u_start..], &redo_ids[r_start..]) > PERSIST_MAX_BLOB_BYTES
        && redo_ids.len() - r_start > 1
    {
        r_start += 1;
    }
    (u_start, r_start)
}

/// deserializePersistedSnap channel split: offsets for slicing the
/// flattened blob into channels (None = empty chLens -> null chRef).
pub fn blob_channel_offsets(ch_lens: &[usize]) -> Option<Vec<usize>> {
    if ch_lens.is_empty() {
        return None;
    }
    let mut offs = Vec::with_capacity(ch_lens.len());
    let mut off = 0usize;
    for &len in ch_lens {
        offs.push(off);
        off += len;
    }
    Some(offs)
}

/// trimUndoSnapChRefMemory plan: for undo then redo stacks (newest
/// first), returns per-entry keep flags. Entry i is dropped (chRef=null)
/// iff it carries channels, exceeds the remaining budget, and has a
/// persisted blob id.
pub fn plan_trim_chref(
    undo: &[(u64, bool)],
    redo: &[(u64, bool)],
) -> (Vec<bool>, Vec<bool>) {
    let mut used: u64 = 0;
    let visit = |entries: &[(u64, bool)], used: &mut u64| -> Vec<bool> {
        let mut keep = vec![true; entries.len()];
        for (i, &(bytes, has_blob)) in entries.iter().enumerate().rev() {
            if bytes == 0 {
                continue;
            }
            if *used + bytes <= UNDO_INMEM_CHREF_MAX_BYTES {
                *used += bytes;
            } else if has_blob {
                keep[i] = false;
            }
        }
        keep
    };
    let undo_keep = visit(undo, &mut used);
    let redo_keep = visit(redo, &mut used);
    (undo_keep, redo_keep)
}

#[cfg_attr(feature = "ffi", no_mangle)]
pub extern "C" fn undo_serialize_snap_json(
    snap_ptr: usize,
    snap_len: i32,
    timestamp_ms: f64,
    seq: f64,
    out_ptr: usize,
    out_cap: i32,
) -> i32 {
    let Some(snap) = super::json_from_bytes(snap_ptr, snap_len) else {
        return -1;
    };
    let mut seqv = seq as i64;
    let mut store: HashMap<String, (String, u64)> = HashMap::new();
    let (out, new_entry) = serialize_snap_plan(&snap, timestamp_ms as i64, &mut seqv, &mut store);
    let wrapped = json!({
        "snap": out,
        "blobId": new_entry.as_ref().map(|e| Value::String(e.0.clone())).unwrap_or(Value::Null),
        "blobBytes": new_entry.map(|e| json!(e.1)).unwrap_or(Value::Null),
        "nextSeq": seqv,
    });
    super::write_text_out(&wrapped.to_string(), out_ptr, out_cap)
}

#[cfg_attr(feature = "ffi", no_mangle)]
pub extern "C" fn undo_persist_eviction_json(
    in_ptr: usize,
    in_len: i32,
    out_ptr: usize,
    out_cap: i32,
) -> i32 {
    let Some(input) = super::json_from_bytes(in_ptr, in_len) else {
        return -1;
    };
    let ids_of = |key: &str| -> Vec<Option<String>> {
        input
            .get(key)
            .and_then(|v| v.as_array())
            .map(|a| {
                a.iter()
                    .map(|x| x.as_str().map(|s| s.to_string()))
                    .collect()
            })
            .unwrap_or_default()
    };
    let mut sizes: HashMap<String, u64> = HashMap::new();
    if let Some(obj) = input.get("sizes").and_then(|v| v.as_object()) {
        for (k, v) in obj {
            if let Some(n) = v.as_u64().or_else(|| v.as_f64().map(|x| x as u64)) {
                sizes.insert(k.clone(), n);
            }
        }
    }
    let current = input.get("currentId").and_then(|v| v.as_str());
    let (du, dr) = plan_persist_eviction(&ids_of("undoIds"), &ids_of("redoIds"), &sizes, current);
    let wrapped = json!({ "dropUndo": du, "dropRedo": dr });
    super::write_text_out(&wrapped.to_string(), out_ptr, out_cap)
}

#[cfg_attr(feature = "ffi", no_mangle)]
pub extern "C" fn undo_trim_plan_json(
    in_ptr: usize,
    in_len: i32,
    out_ptr: usize,
    out_cap: i32,
) -> i32 {
    let Some(input) = super::json_from_bytes(in_ptr, in_len) else {
        return -1;
    };
    let entries = |key: &str| -> Vec<(u64, bool)> {
        input
            .get(key)
            .and_then(|v| v.as_array())
            .map(|a| {
                a.iter()
                    .filter_map(|e| {
                        let arr = e.as_array()?;
                        let bytes = arr.first()?.as_u64().or_else(|| arr.first()?.as_f64().map(|x| x as u64))?;
                        let has_blob = arr.get(1).map(|v| matches!(v, Value::Bool(true))).unwrap_or(false);
                        Some((bytes, has_blob))
                    })
                    .collect()
            })
            .unwrap_or_default()
    };
    let (undo_keep, redo_keep) = plan_trim_chref(&entries("undo"), &entries("redo"));
    let wrapped = json!({ "undoKeep": undo_keep, "redoKeep": redo_keep });
    super::write_text_out(&wrapped.to_string(), out_ptr, out_cap)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn poll_gating() {
        assert_eq!(poll_decision(false, false, true, false, 5, 5, 1), POLL_SKIP_UNCHANGED);
        assert_eq!(poll_decision(false, false, true, false, 5, 5, 5), POLL_RUN_HASH);
        assert_eq!(poll_decision(false, false, true, false, 6, 5, 1), POLL_RUN_HASH);
        assert_eq!(poll_decision(true, false, true, false, 6, 5, 1), POLL_SKIP_INACTIVE);
        assert_eq!(poll_decision(false, false, true, true, 6, 5, 1), POLL_SKIP_INACTIVE);
        assert_eq!(poll_decision(false, false, false, false, 6, 5, 1), POLL_SKIP_INACTIVE);
    }

    #[test]
    fn coalesce_and_caps() {
        assert!(!should_push(Some("EQ / pipeline change"), "EQ / pipeline change", 1000.0, 900.0));
        assert!(should_push(Some("EQ / pipeline change"), "EQ / pipeline change", 3000.0, 900.0));
        assert!(should_push(Some("other"), "EQ / pipeline change", 1000.0, 900.0));
        assert!(should_push(None, "x", 0.0, 0.0));
        assert_eq!(stack_shift_count(31), 1);
        assert_eq!(stack_shift_count(30), 0);
        assert_eq!(persist_window_start(40), 15);
        assert_eq!(persist_window_start(10), 0);
    }

    #[test]
    fn diff_labels() {
        let prev = json!({ "j": { "preset": { "a": 1 } }, "b": { "brirLoaded": false } });
        let cur_brir = json!({ "j": { "preset": { "a": 1 } }, "b": { "brirLoaded": true } });
        assert_eq!(undo_diff_label(&prev, &cur_brir), "BRIR load / synthesis");
        let cur_eq = json!({ "j": { "preset": { "a": 2 } }, "b": { "brirLoaded": false } });
        assert_eq!(undo_diff_label(&prev, &cur_eq), "EQ / pipeline change");
        assert_eq!(undo_diff_label(&prev, &prev.clone()), "settings change");
    }

    #[test]
    fn persist_plans() {
        // Shared blob across stacks counts once.
        let mut sizes = HashMap::new();
        sizes.insert("b1".to_string(), 40u64 * 1024 * 1024);
        sizes.insert("b2".to_string(), 40u64 * 1024 * 1024);
        let undo = vec![Some("b1".to_string()), Some("b2".to_string())];
        let redo = vec![Some("b1".to_string())];
        // total = 80MB > 64MB: drop oldest undo (b1 still used by redo+current none) -> stays 80? b1 in redo, b2 in undo => still 80 after dropping undo[0]; loop stops at len 1.
        let (du, dr) = plan_persist_eviction(&undo, &redo, &sizes, None);
        assert_eq!((du, dr), (1, 0));

        let mut store: HashMap<String, (String, u64)> = HashMap::new();
        let mut seq = 0i64;
        let snap = json!({ "j": { "x": 1 }, "b": {}, "_chRefId": "ch-a", "_chLens": [100, 50] });
        let (ser, entry) = serialize_snap_plan(&snap, 999, &mut seq, &mut store);
        assert_eq!(ser["brirBlobId"], json!("b999_0"));
        assert_eq!(entry.unwrap().1, 600);
        let (ser2, entry2) = serialize_snap_plan(&snap, 1000, &mut seq, &mut store);
        assert_eq!(ser2["brirBlobId"], json!("b999_0"));
        assert!(entry2.is_none());

        assert_eq!(blob_channel_offsets(&[100, 50]), Some(vec![0, 100]));
        assert_eq!(blob_channel_offsets(&[]), None);

        let undo = vec![(4 * 1024 * 1024u64, true), (6 * 1024 * 1024u64, true), (1 * 1024 * 1024u64, false)];
        let (keep_u, _) = plan_trim_chref(&undo, &[]);
        // newest first: idx2 (1MB, no blob -> kept resident regardless), idx1 (6MB fits: used 7MB), idx0 (4MB would exceed 8MB -> dropped)
        assert_eq!(keep_u, vec![false, true, true]);
    }
}
