//! MyBRIR app-logic core (WASM, ABI 1): pure decision/math helpers that
//! used to live as JS loops in js/undo-redo.js, js/live-routing.js,
//! js/mushra-loudness-and-generation.js and js/preset-library.js.
//! Plain extern "C" surface over linear memory (same pattern as the DSP
//! cores); JS keeps all DOM/device/timer side effects and applies the
//! decisions returned here.

// talc dynamic WASM allocator (replaces dlmalloc in the shipped build;
// host tests keep the system allocator via the cfg).
#[cfg(all(not(target_feature = "atomics"), target_family = "wasm"))]
#[global_allocator]
static TALC: talc::wasm::WasmDynamicTalc = talc::wasm::new_wasm_dynamic_allocator();

// The idb artifact is a separate wasm-bindgen build of this crate; it
// does not need the 228 KB data archives (queries live in the raw
// artifact), so exclude them there.
#[cfg(not(feature = "idb"))]
pub mod assets;

#[cfg(feature = "idb")]
mod idb;

// R2 pure ports (behind oracles in tests/r2-oracle.mjs). Excluded from
// the idb artifact build, which stays a lean rexie-only glue binary.
#[cfg(not(feature = "idb"))]
pub mod corrections;
#[cfg(not(feature = "idb"))]
pub mod graph;
#[cfg(not(feature = "idb"))]
pub mod live;
#[cfg(not(feature = "idb"))]
pub mod exporters;
#[cfg(not(feature = "idb"))]
pub mod mushra;
#[cfg(not(feature = "idb"))]
pub mod parsers;
#[cfg(not(feature = "idb"))]
pub mod undo;

#[no_mangle]
pub extern "C" fn abi_version() -> u32 {
    1
}

#[no_mangle]
pub extern "C" fn alloc_bytes(n: i32) -> usize {
    let words = (n.max(0) as usize).div_ceil(8);
    let mut v = vec![0u64; words.max(1)];
    let ptr = v.as_mut_ptr() as usize;
    std::mem::forget(v);
    ptr
}

#[no_mangle]
pub extern "C" fn free_bytes(ptr: usize, n: i32) {
    if ptr == 0 {
        return;
    }
    let words = (n.max(0) as usize).div_ceil(8).max(1);
    let v: Vec<u64> = unsafe { Vec::from_raw_parts(ptr as *mut u64, words, words) };
    drop(v);
}

fn sl_u8(ptr: usize, len: usize) -> &'static mut [u8] {
    if len == 0 || ptr == 0 {
        &mut []
    } else {
        unsafe { core::slice::from_raw_parts_mut(ptr as *mut u8, len) }
    }
}
fn sl_u8_c(ptr: usize, len: usize) -> &'static [u8] {
    if len == 0 || ptr == 0 {
        &[]
    } else {
        unsafe { core::slice::from_raw_parts(ptr as *const u8, len) }
    }
}
fn sl_f64(ptr: usize, len: usize) -> &'static mut [f64] {
    if len == 0 || ptr == 0 {
        &mut []
    } else {
        unsafe { core::slice::from_raw_parts_mut(ptr as *mut f64, len) }
    }
}
fn sl_f64_c(ptr: usize, len: usize) -> &'static [f64] {
    if len == 0 || ptr == 0 {
        &[]
    } else {
        unsafe { core::slice::from_raw_parts(ptr as *const f64, len) }
    }
}
fn sl_u32(ptr: usize, len: usize) -> &'static mut [u32] {
    if len == 0 || ptr == 0 {
        &mut []
    } else {
        unsafe { core::slice::from_raw_parts_mut(ptr as *mut u32, len) }
    }
}
fn sl_u64(ptr: usize, len: usize) -> &'static mut [u64] {
    if len == 0 || ptr == 0 {
        &mut []
    } else {
        unsafe { core::slice::from_raw_parts_mut(ptr as *mut u64, len) }
    }
}
fn n32(v: i32) -> usize {
    v.max(0) as usize
}

/// Shared extern "C" text-out convention: returns needed length when the
/// buffer is too small, else bytes written; -1 on malformed input.
pub(crate) fn write_text_out(text: &str, out_ptr: usize, out_cap: i32) -> i32 {
    let bytes = text.as_bytes();
    let cap = n32(out_cap);
    if cap < bytes.len() {
        return bytes.len() as i32;
    }
    let out = sl_u8(out_ptr, cap);
    out[..bytes.len()].copy_from_slice(bytes);
    bytes.len() as i32
}

pub(crate) fn json_from_bytes(ptr: usize, len: i32) -> Option<serde_json::Value> {
    if ptr == 0 || len <= 0 {
        return None;
    }
    serde_json::from_slice(sl_u8_c(ptr, n32(len))).ok()
}

// ---------------------------------------------------------------------------
// Undo snapshot hashing (js/undo-redo.js undoLiveHash): the JS poll
// stringifies the watched state slices every tick; comparing two std
// SipHash-1-3 hashes (prefix-decorrelated) + length replaces comparing
// the full strings. Both sides of every comparison are produced by this
// same binary, so cross-version hash stability is not required. The
// exact snapshot/compare path still runs whenever the hash differs.
// ---------------------------------------------------------------------------

use std::hash::{Hash, Hasher};

fn sip_hash128(data: &[u8]) -> [u64; 2] {
    let mut out = [0u64; 2];
    for (slot, prefix) in out.iter_mut().zip([0xa5u8, 0x5au8]) {
        let mut h = std::collections::hash_map::DefaultHasher::new();
        h.write_u8(prefix);
        data.hash(&mut h);
        *slot = h.finish();
    }
    out
}

/// out: u64[3] = [siphash(prefix 0xa5), siphash(prefix 0x5a), len]
#[no_mangle]
pub extern "C" fn hash128(data_ptr: usize, data_len: i32, out_ptr: usize) -> i32 {
    let data = sl_u8_c(data_ptr, n32(data_len));
    let out = sl_u64(out_ptr, 3);
    if out.len() < 3 {
        return 0;
    }
    let [a, b] = sip_hash128(data);
    out[0] = a;
    out[1] = b;
    out[2] = data.len() as u64;
    1
}

// ---------------------------------------------------------------------------
// MUSHRA variant bias math (js/mushra-loudness-and-generation.js
// makeShelfBias / makeBellBias, exact formulas).
// ---------------------------------------------------------------------------

#[no_mangle]
pub extern "C" fn shelf_bias(f: f64, fc: f64, gain_db: f64, is_high: i32) -> f64 {
    let ratio = if is_high != 0 { f / fc } else { fc / f };
    gain_db / (1.0 + ratio.max(1e-4).powf(-2.4))
}

#[no_mangle]
pub extern "C" fn bell_bias(f: f64, f0: f64, gain_db: f64, q: f64) -> f64 {
    // JS: Math.log2(Math.max(1e-4, f) / f0)
    let oct = (f.max(1e-4) / f0).log2();
    let bw = 1.0 / q.max(0.25);
    let x = oct / (0.65 * bw);
    gain_db * (-0.5 * x * x).exp()
}

// ---------------------------------------------------------------------------
// Live-routing decisions (js/live-routing.js). JS owns timers, DOM and
// device calls; these pure predicates mirror maybeAutoSuspendContext and
// the classification half of detectAndRecoverWedge.
// ---------------------------------------------------------------------------

/// maybeAutoSuspendContext gate: returns 1 when the context should be
/// auto-suspended now.
#[no_mangle]
pub extern "C" fn should_auto_suspend(
    ctx_running: i32,
    pref_on: i32,
    live_active: i32,
    paused: i32,
    idle_ms: f64,
) -> i32 {
    if ctx_running == 0 || pref_on == 0 || live_active != 0 || paused == 0 {
        return 0;
    }
    if idle_ms < 60000.0 {
        return 0;
    }
    1
}

// Wedge detector actions.
pub const WEDGE_RESET: i32 = 0; // reset detector state, no recovery
pub const WEDGE_SEED: i32 = 1; // first running sample: seed timestamps, wait
pub const WEDGE_WAIT: i32 = 2; // stuck sample counted, recovery not yet due
pub const WEDGE_TRIGGER: i32 = 3; // stuck confirmed: run recovery ladder

/// Classification half of detectAndRecoverWedge (state stays in JS).
/// Inputs:
/// - gate_open: shouldFlow && ctx present && not closed && not autoSuspended
/// - state_code: 0 running, 1 suspended/interrupted, 2 other/closed
/// - advanced: ctx.currentTime - lastTime (valid when has_last && running)
/// - has_last: lastTime was set
/// - wall_delta_ms: wall clock since previous sample (0 if none)
/// - out_ts_delta: outputTimestamp.contextTime delta, or NaN when the
///   1 s-spaced check does not apply / timestamp unavailable
/// - stuck_count: current consecutive-stuck count (JS-owned)
/// - recovery_busy: recovery in flight / ladder running
/// - since_recovery_ms: wall since last recovery trigger (large if never)
/// Output action as above. JS applies the same state writes as before:
/// suspended/interrupted records lastTime=now + clears lastContextTime;
/// running with no last seeds timestamps and waits; every sampled tick
/// updates wedgeLastSampleTs and increments/resets the stuck counter
/// according to `stuck` semantics encoded in the return: TRIGGER means
/// count reached >= 2 with no recovery busy and >= 8 s elapsed (JS then
/// logs + marks sinkNeedsRebind + requests recovery, exactly as before).
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub extern "C" fn wedge_decide(
    gate_open: i32,
    state_code: i32,
    has_last: i32,
    advanced: f64,
    wall_delta_ms: f64,
    out_ts_delta: f64,
    stuck_count: i32,
    recovery_busy: i32,
    since_recovery_ms: f64,
) -> i32 {
    if gate_open == 0 {
        return WEDGE_RESET;
    }
    let stuck: bool;
    match state_code {
        1 => {
            stuck = true;
        }
        0 => {
            if has_last == 0 {
                return WEDGE_SEED;
            }
            if advanced < 0.05 {
                stuck = true;
            } else if wall_delta_ms >= 400.0 && out_ts_delta.is_finite() && out_ts_delta < 0.02 {
                stuck = true;
            } else {
                stuck = false;
            }
        }
        _ => return WEDGE_RESET,
    }
    if !stuck {
        return WEDGE_RESET;
    }
    // JS increments the counter, then requires >= 2 samples.
    if stuck_count + 1 < 2 {
        return WEDGE_WAIT;
    }
    if recovery_busy != 0 {
        return WEDGE_WAIT;
    }
    if since_recovery_ms < 8000.0 {
        return WEDGE_WAIT;
    }
    WEDGE_TRIGGER
}

// ---------------------------------------------------------------------------
// Share-link base64url codec (js/preset-library.js b64urlEncode/Decode;
// deflate itself stays on the native CompressionStream API). Uses the
// `base64` crate (URL_SAFE_NO_PAD). Decode accepts both alphabets and
// optional padding like the JS replace-then-atob path; it returns -1 on
// invalid input (JS atob throws) or insufficient capacity.
// ---------------------------------------------------------------------------

use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine as _};

#[no_mangle]
pub extern "C" fn b64url_encode(data_ptr: usize, data_len: i32, out_ptr: usize, out_cap: i32) -> i32 {
    let data = sl_u8_c(data_ptr, n32(data_len));
    let cap = n32(out_cap);
    let need = URL_SAFE_NO_PAD.encode(data).len();
    if cap < need {
        return need as i32;
    }
    let out = sl_u8(out_ptr, cap);
    let encoded = URL_SAFE_NO_PAD.encode(data);
    out[..encoded.len()].copy_from_slice(encoded.as_bytes());
    encoded.len() as i32
}

#[no_mangle]
pub extern "C" fn b64url_decode(data_ptr: usize, data_len: i32, out_ptr: usize, out_cap: i32) -> i32 {
    let data = sl_u8_c(data_ptr, n32(data_len));
    let cap = n32(out_cap);
    let out = sl_u8(out_ptr, cap);
    // atob rejects length % 4 == 1 (after padding strip, as JS does).
    let mut end = data.len();
    while end > 0 && data[end - 1] == b'=' {
        end -= 1;
    }
    if end % 4 == 1 {
        return -1;
    }
    // Accept both alphabets: normalize '+'/'/' to '-'/'_' for the engine.
    let mut normalized: Vec<u8> = Vec::with_capacity(end);
    for &b in &data[..end] {
        normalized.push(match b {
            b'+' => b'-',
            b'/' => b'_',
            _ => b,
        });
    }
    let Ok(decoded) = URL_SAFE_NO_PAD.decode(&normalized) else {
        return -1;
    };
    if decoded.len() > cap {
        return -1;
    }
    out[..decoded.len()].copy_from_slice(&decoded);
    decoded.len() as i32
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hash128_stable() {
        let a = sip_hash128(b"abc");
        let b = sip_hash128(b"abc");
        let c = sip_hash128(b"abd");
        assert_eq!(a, b);
        assert_ne!(a, c);
        assert_ne!(a[0], a[1]);
    }

    #[test]
    fn bias_matches_js_shapes() {
        // shelf_bias(f, 1000, 6, low): 6 / (1 + (1000/f)^-2.4) via ratio=fc/f
        let v = shelf_bias(1000.0, 1000.0, 6.0, 0);
        assert!((v - 3.0).abs() < 1e-12, "{v}");
        let b = bell_bias(1000.0, 1000.0, 5.0, 1.25);
        assert!((b - 5.0).abs() < 1e-12, "{b}");
    }

    #[test]
    fn wedge_gates() {
        assert_eq!(wedge_decide(0, 0, 1, 1.0, 1000.0, 1.0, 5, 0, 99999.0), WEDGE_RESET);
        assert_eq!(wedge_decide(1, 0, 0, 0.0, 0.0, f64::NAN, 0, 0, 0.0), WEDGE_SEED);
        assert_eq!(wedge_decide(1, 0, 1, 0.01, 1000.0, 1.0, 1, 0, 99999.0), WEDGE_TRIGGER);
        assert_eq!(wedge_decide(1, 0, 1, 0.01, 1000.0, 1.0, 0, 0, 99999.0), WEDGE_WAIT);
        assert_eq!(wedge_decide(1, 0, 1, 0.01, 1000.0, 1.0, 3, 0, 100.0), WEDGE_WAIT);
        assert_eq!(wedge_decide(1, 1, 0, 0.0, 0.0, f64::NAN, 3, 0, 99999.0), WEDGE_TRIGGER);
    }

    #[test]
    fn b64_roundtrip() {
        let mut enc = vec![0u8; 64];
        let data = b"hello\x00\xff\xfe world?";
        let n = b64url_encode(data.as_ptr() as usize, data.len() as i32, enc.as_mut_ptr() as usize, 64);
        assert!(n > 0);
        let mut dec = vec![0u8; 64];
        let d = b64url_decode(enc.as_ptr() as usize, n, dec.as_mut_ptr() as usize, 64);
        assert_eq!(&dec[..d as usize], data.as_slice());
        assert_eq!(b64url_decode(b"a".as_ptr() as usize, 1, dec.as_mut_ptr() as usize, 64), -1);
    }
}
