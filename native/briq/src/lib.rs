//! briq DSP core (WASM, ABI 1).
//!
//! A lightweight Rust DSP engine for this app, covering the effects the
//! playback chain uses (Volume, IR reverb, TiltEQ, StereoBlend,
//! CrossfeedFilter, StereoBalance, FifteenBandPEQ) plus common cousins
//! (FiveBandPEQ, MSMatrix, Mute, PolarityInversion, Delay, TimeAlignment,
//! HiPassFilter, LoPassFilter).
//!
//! Kernel semantics follow the reference implementation the app previously
//! ran (upstream EffeTune C++ sources, MIT, Frieve-A/effetune v2.23.0) so the
//! output matches within the documented equivalence gate (-80 dB rel RMS vs
//! the reference engine).
//!
//! Program format (uploaded by the host into `program_ptr` as u32 words):
//!   [0] magic 0x45544331 "ETC1"   [1] version 1
//!   [2] max_frames               [3] op_count
//!   [4] param_count (f64)        [5] flags (bit0 = IR present)
//!   [6] ir_channels              [7] ir_frames
//!   [8] latency                  [9] sample_rate (f32 bits)
//!   [10] topology (1 mono, 2 independent, 3 true stereo)
//!   [11] reserved
//!   then op_count records of 8 u32 words:
//!     kind, channel_spec (i32), param_ofs (f64 index), param_count,
//!     aux0..aux3
//!   then param_count f64 values.
//! IR samples are uploaded separately into `ir_ptr` (channel-major f32)
//! BEFORE `load_program` is called.

mod cascade;
pub mod compiler;
mod convolver;
mod fft;
mod limiter;
use convolver::Timing;

// talc dynamic WASM allocator (replaces dlmalloc in the shipped build;
// host tests keep the system allocator via the cfg).
#[cfg(all(feature = "ffi", not(target_feature = "atomics"), target_family = "wasm"))]
#[global_allocator]
static TALC: talc::wasm::WasmDynamicTalc = talc::wasm::new_wasm_dynamic_allocator();

// Test-only counting allocator guard: proves the audio-thread entry points
// (process / patch_params) perform zero heap allocations. Counting is
// thread-local, so parallel tests cannot pollute a guard window; the
// wrapper is cfg(test)-only and never ships in the WASM build.
#[cfg(test)]
mod alloc_counter {
    use std::alloc::{GlobalAlloc, Layout, System};
    use std::cell::Cell;

    thread_local! {
        static ALLOC_ENABLED: Cell<bool> = const { Cell::new(false) };
        static ALLOC_COUNT: Cell<usize> = const { Cell::new(0) };
    }

    pub struct CountingAlloc;

    unsafe impl GlobalAlloc for CountingAlloc {
        unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
            let _ = ALLOC_ENABLED.try_with(|e| {
                if e.get() {
                    let _ = ALLOC_COUNT.try_with(|c| c.set(c.get() + 1));
                }
            });
            unsafe { System.alloc(layout) }
        }
        unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
            unsafe { System.dealloc(ptr, layout) }
        }
    }

    #[global_allocator]
    static GLOBAL_COUNTER: CountingAlloc = CountingAlloc;

    pub fn start() {
        let _ = ALLOC_COUNT.try_with(|c| c.set(0));
        let _ = ALLOC_ENABLED.try_with(|e| e.set(true));
    }
    pub fn stop() -> usize {
        let _ = ALLOC_ENABLED.try_with(|e| e.set(false));
        ALLOC_COUNT.try_with(|c| c.get()).unwrap_or(0)
    }
}

use convolver::{Convolver, Path};

const MAX_FRAMES: usize = 2048;
const MAX_CHANNELS: usize = 2;
const PROGRAM_CAPACITY: usize = 65536;
const MAGIC: u32 = 0x4554_4331; // "ETC1"
const ABI_VERSION: u32 = 1;

// Op kinds (shared with the host compiler).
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
const OP_HIPASS: u32 = 12;
const OP_LOPASS: u32 = 13;
const OP_LIMITER: u32 = 14;

// ---------------------------------------------------------------------------
// Static host-visible buffers
// ---------------------------------------------------------------------------

static mut PROGRAM: [u8; PROGRAM_CAPACITY] = [0; PROGRAM_CAPACITY];
/// IR staging, reserved by the host for the exact IR length and released
/// after `load_program` copies it into the convolvers.
static mut IR_STAGING: Vec<f32> = Vec::new();
static mut STAGING_IN: [f32; MAX_CHANNELS * MAX_FRAMES] = [0.0; MAX_CHANNELS * MAX_FRAMES];
/// Host staging for patch_params values (f64-aligned, 2 KiB).
static mut PATCHBUF: [f64; 256] = [0.0; 256];
static mut STAGING_OUT: [f32; MAX_CHANNELS * MAX_FRAMES] = [0.0; MAX_CHANNELS * MAX_FRAMES];

#[cfg_attr(feature = "ffi", no_mangle)]
pub extern "C" fn alloc_bytes(n: i32) -> usize {
    let words = (n.max(0) as usize).div_ceil(8);
    let mut v = vec![0u64; words.max(1)];
    let ptr = v.as_mut_ptr() as usize;
    std::mem::forget(v);
    ptr
}

#[cfg_attr(feature = "ffi", no_mangle)]
pub extern "C" fn free_bytes(ptr: usize, n: i32) {
    if ptr == 0 {
        return;
    }
    let words = (n.max(0) as usize).div_ceil(8).max(1);
    let v: Vec<u64> = unsafe { Vec::from_raw_parts(ptr as *mut u64, words, words) };
    drop(v);
}

#[cfg_attr(feature = "ffi", no_mangle)]
pub extern "C" fn abi_version() -> u32 {
    ABI_VERSION
}

#[cfg_attr(feature = "ffi", no_mangle)]
pub extern "C" fn magic() -> u32 {
    MAGIC
}

/// Relaxed-SIMD (FMA) kernel selection, set by the host at init after a
/// `WebAssembly.validate` probe. Default off: the plain SIMD128 kernels run
/// (bit-identical to the pre-relaxed baseline). Optional export — hosts
/// predating it simply never call it.
pub(crate) static RELAXED_SIMD: core::sync::atomic::AtomicBool =
    core::sync::atomic::AtomicBool::new(false);

#[inline(always)]
pub(crate) fn relaxed_enabled() -> bool {
    RELAXED_SIMD.load(core::sync::atomic::Ordering::Relaxed)
}

#[cfg_attr(feature = "ffi", no_mangle)]
pub extern "C" fn set_relaxed_simd(on: u32) {
    RELAXED_SIMD.store(on != 0, core::sync::atomic::Ordering::Relaxed);
}

/// Frames of every `process` call of a real-time host, 0 if they vary. Read by
/// `load_program`: the convolver then runs in step with the calls and adds no
/// latency of its own.
static HOST_BLOCK: core::sync::atomic::AtomicUsize = core::sync::atomic::AtomicUsize::new(0);

#[cfg_attr(feature = "ffi", no_mangle)]
pub extern "C" fn set_host_block(frames: u32) {
    HOST_BLOCK.store(frames as usize, core::sync::atomic::Ordering::Relaxed);
}

/// From this many frames on, a step costs no more than blocks of 1024
/// (tests/briq-bench.mjs).
const MIN_STEP: usize = 256;

fn timing(latency: usize, host_block: usize) -> Timing {
    let steps = host_block.is_power_of_two() && (convolver::DIRECT_HEAD..=MAX_FRAMES).contains(&host_block);
    if steps && host_block >= latency.clamp(convolver::DIRECT_HEAD, MIN_STEP) {
        Timing::InStep(host_block)
    } else {
        Timing::Latency(latency)
    }
}

#[cfg_attr(feature = "ffi", no_mangle)]
pub extern "C" fn relaxed_simd() -> u32 {
    relaxed_enabled() as u32
}

#[cfg_attr(feature = "ffi", no_mangle)]
pub extern "C" fn max_frames() -> u32 {
    MAX_FRAMES as u32
}

#[cfg_attr(feature = "ffi", no_mangle)]
pub extern "C" fn program_ptr() -> *mut u8 {
    core::ptr::addr_of_mut!(PROGRAM) as *mut u8
}

#[cfg_attr(feature = "ffi", no_mangle)]
pub extern "C" fn program_capacity() -> u32 {
    PROGRAM_CAPACITY as u32
}

/// Reserves `samples` f32 of IR staging and returns its pointer (0 on OOM).
/// The host writes the channel-major IR there before calling `load_program`.
#[cfg_attr(feature = "ffi", no_mangle)]
pub extern "C" fn ir_reserve(samples: u32) -> *mut f32 {
    let mut v: Vec<f32> = Vec::new();
    if v.try_reserve_exact(samples as usize).is_err() {
        return core::ptr::null_mut();
    }
    v.resize(samples as usize, 0.0);
    let ptr = v.as_mut_ptr();
    unsafe { IR_STAGING = v };
    ptr
}

#[cfg_attr(feature = "ffi", no_mangle)]
pub extern "C" fn ir_ptr() -> *mut f32 {
    unsafe { IR_STAGING.as_mut_ptr() }
}

#[cfg_attr(feature = "ffi", no_mangle)]
pub extern "C" fn staging_in_ptr() -> *mut f32 {
    core::ptr::addr_of_mut!(STAGING_IN) as *mut f32
}

#[cfg_attr(feature = "ffi", no_mangle)]
pub extern "C" fn patch_ptr() -> *mut u8 {
    core::ptr::addr_of_mut!(PATCHBUF) as *mut u8
}

#[cfg_attr(feature = "ffi", no_mangle)]
pub extern "C" fn staging_out_ptr() -> *mut f32 {
    core::ptr::addr_of_mut!(STAGING_OUT) as *mut f32
}

// ---------------------------------------------------------------------------
// Biquad primitives (upstream: f64 coefficients + f64 DF1 state, f32 audio)
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Default)]
struct Coefs {
    b0: f64,
    b1: f64,
    b2: f64,
    a1: f64,
    a2: f64,
}

impl Coefs {
    fn identity() -> Coefs {
        Coefs { b0: 1.0, ..Default::default() }
    }
    fn is_identity(&self) -> bool {
        self.b0 == 1.0 && self.b1 == 0.0 && self.b2 == 0.0 && self.a1 == 0.0 && self.a2 == 0.0
    }
}

#[derive(Clone, Copy, Default)]
struct BState {
    x1: f64,
    x2: f64,
    y1: f64,
    y2: f64,
}

#[inline(always)]
fn biquad_df1(x: f64, c: &Coefs, s: &mut BState) -> f64 {
    let y = c.b0 * x + c.b1 * s.x1 + c.b2 * s.x2 - c.a1 * s.y1 - c.a2 * s.y2;
    s.x2 = s.x1;
    s.x1 = x;
    s.y2 = s.y1;
    s.y1 = y;
    y
}

/// Silence-skip threshold for DF1 state magnitudes (f64 audio path).
/// Below this, a biquad's ring-down output is < ~1e-11 absolute
/// (-220 dBFS): flushing the state to zero is inaudible by orders of
/// magnitude and stops denormal-adjacent decay from costing real time.
const SILENCE_STATE_EPS: f64 = 1e-12;

#[inline(always)]
fn state_is_silent(s: &BState) -> bool {
    s.x1.abs() < SILENCE_STATE_EPS
        && s.x2.abs() < SILENCE_STATE_EPS
        && s.y1.abs() < SILENCE_STATE_EPS
        && s.y2.abs() < SILENCE_STATE_EPS
}

#[inline]
fn block_all_zero(a: &[f32]) -> bool {
    #[cfg(all(target_arch = "wasm32", target_feature = "simd128"))]
    unsafe {
        use core::arch::wasm32::*;
        let zero = f32x4_splat(0.0);
        let p = a.as_ptr();
        let mut i = 0usize;
        let n = a.len();
        while i + 8 <= n {
            let v0 = v128_load(p.add(i) as *const v128);
            let v1 = v128_load(p.add(i + 4) as *const v128);
            // f32x4_ne(v, 0.0) is true for any non-zero float AND NaN, false for ±0.0.
            let nz = v128_or(f32x4_ne(v0, zero), f32x4_ne(v1, zero));
            if v128_any_true(nz) {
                return false;
            }
            i += 8;
        }
        while i < n {
            if *p.add(i) != 0.0 {
                return false;
            }
            i += 1;
        }
        true
    }
    #[cfg(not(all(target_arch = "wasm32", target_feature = "simd128")))]
    {
        a.iter().all(|&v| v == 0.0)
    }
}

#[inline]
fn scale_f32_slice(dst: &mut [f32], src: &[f32], gain: f32) {
    let n = dst.len().min(src.len());
    #[cfg(all(target_arch = "wasm32", target_feature = "simd128"))]
    unsafe {
        use core::arch::wasm32::*;
        let gv = f32x4_splat(gain);
        let dp = dst.as_mut_ptr();
        let sp = src.as_ptr();
        let mut i = 0;
        while i + 8 <= n {
            v128_store(dp.add(i) as *mut v128, f32x4_mul(v128_load(sp.add(i) as *const v128), gv));
            v128_store(dp.add(i + 4) as *mut v128, f32x4_mul(v128_load(sp.add(i + 4) as *const v128), gv));
            i += 8;
        }
        while i + 4 <= n {
            v128_store(dp.add(i) as *mut v128, f32x4_mul(v128_load(sp.add(i) as *const v128), gv));
            i += 4;
        }
        while i < n {
            *dp.add(i) = *sp.add(i) * gain;
            i += 1;
        }
        return;
    }
    #[cfg(not(all(target_arch = "wasm32", target_feature = "simd128")))]
    for (o, &w) in dst[..n].iter_mut().zip(&src[..n]) {
        *o = w * gain;
    }
}

#[inline]
fn scale_f32_in_place(buf: &mut [f32], gain: f32) {
    let n = buf.len();
    #[cfg(all(target_arch = "wasm32", target_feature = "simd128"))]
    unsafe {
        use core::arch::wasm32::*;
        let gv = f32x4_splat(gain);
        let p = buf.as_mut_ptr();
        let mut i = 0;
        while i + 8 <= n {
            v128_store(p.add(i) as *mut v128, f32x4_mul(v128_load(p.add(i) as *const v128), gv));
            v128_store(p.add(i + 4) as *mut v128, f32x4_mul(v128_load(p.add(i + 4) as *const v128), gv));
            i += 8;
        }
        while i + 4 <= n {
            v128_store(p.add(i) as *mut v128, f32x4_mul(v128_load(p.add(i) as *const v128), gv));
            i += 4;
        }
        while i < n {
            *p.add(i) *= gain;
            i += 1;
        }
        return;
    }
    #[cfg(not(all(target_arch = "wasm32", target_feature = "simd128")))]
    for x in &mut buf[..n] {
        *x *= gain;
    }
}

/// Runs one band over one or two channels. Steady state (no coefficient
/// ramp pending) uses the fixed target coefficients with no per-sample math,
/// matching upstream's filterBandLanes fast path.
#[inline(always)]
fn filter_lanes(l: &mut [f32], r: Option<&mut [f32]>, ramp: &Ramp, sl: &mut BState, sr: &mut BState) {
    // States live in locals for the whole block (upstream processChannelLanes)
    // and slices are exactly-sized, so the loops carry no bounds checks.
    let mut st_l = *sl;
    if let Some(r) = r {
        let mut st_r = *sr;
        if ramp.remaining == 0
            && state_is_silent(&st_l)
            && state_is_silent(&st_r)
            && block_all_zero(l)
            && block_all_zero(r)
        {
            // Silent block, decayed state: output stays the zero input.
            st_l = BState::default();
            st_r = BState::default();
        } else if ramp.remaining == 0 {
            let co = ramp.target;
            filter_pair_steady(l, r, &co, &mut st_l, &mut st_r);
        } else {
            for (f, (lv, rv)) in l.iter_mut().zip(r.iter_mut()).enumerate() {
                let co = ramp.value(f);
                let yl = biquad_df1(*lv as f64, &co, &mut st_l);
                let yr = biquad_df1(*rv as f64, &co, &mut st_r);
                *lv = yl as f32;
                *rv = yr as f32;
            }
        }
        *sr = st_r;
    } else if ramp.remaining == 0 && state_is_silent(&st_l) && block_all_zero(l) {
        st_l = BState::default();
    } else if ramp.remaining == 0 {
        let co = ramp.target;
        for lv in l.iter_mut() {
            let y = biquad_df1(*lv as f64, &co, &mut st_l);
            *lv = y as f32;
        }
    } else {
        for (f, lv) in l.iter_mut().enumerate() {
            let co = ramp.value(f);
            let y = biquad_df1(*lv as f64, &co, &mut st_l);
            *lv = y as f32;
        }
    }
    *sl = st_l;
}

/// Steady-state dual-channel DF1 with fixed coefficients. The SIMD128
/// version packs (L, R) into one f64x2 and runs both lanes in lockstep:
/// same operations in the same order per lane, so output is bit-identical
/// to the scalar loop.
#[cfg(all(target_arch = "wasm32", target_feature = "simd128"))]
#[target_feature(enable = "relaxed-simd")]
unsafe fn filter_pair_steady_relaxed(l: &mut [f32], r: &mut [f32], co: &Coefs, sl: &mut BState, sr: &mut BState) {
    unsafe {
        use core::arch::wasm32::*;
        let b0 = f64x2_splat(co.b0);
        let b1 = f64x2_splat(co.b1);
        let b2 = f64x2_splat(co.b2);
        let a1 = f64x2_splat(co.a1);
        let a2 = f64x2_splat(co.a2);
        let mut x1 = f64x2_replace_lane::<1>(f64x2_splat(sl.x1), sr.x1);
        let mut x2 = f64x2_replace_lane::<1>(f64x2_splat(sl.x2), sr.x2);
        let mut y1 = f64x2_replace_lane::<1>(f64x2_splat(sl.y1), sr.y1);
        let mut y2 = f64x2_replace_lane::<1>(f64x2_splat(sl.y2), sr.y2);
        for (lv, rv) in l.iter_mut().zip(r.iter_mut()) {
            let x = f64x2_replace_lane::<1>(f64x2_splat(*lv as f64), *rv as f64);
            // FMA chain (rounding differs from scalar DF1; golden-gated).
            let mut y = f64x2_relaxed_madd(b2, x2, f64x2_mul(b0, x));
            y = f64x2_relaxed_madd(b1, x1, y);
            y = f64x2_relaxed_nmadd(a1, y1, y);
            y = f64x2_relaxed_nmadd(a2, y2, y);
            x2 = x1;
            x1 = x;
            y2 = y1;
            y1 = y;
            *lv = f64x2_extract_lane::<0>(y) as f32;
            *rv = f64x2_extract_lane::<1>(y) as f32;
        }
        sl.x1 = f64x2_extract_lane::<0>(x1);
        sr.x1 = f64x2_extract_lane::<1>(x1);
        sl.x2 = f64x2_extract_lane::<0>(x2);
        sr.x2 = f64x2_extract_lane::<1>(x2);
        sl.y1 = f64x2_extract_lane::<0>(y1);
        sr.y1 = f64x2_extract_lane::<1>(y1);
        sl.y2 = f64x2_extract_lane::<0>(y2);
        sr.y2 = f64x2_extract_lane::<1>(y2);
    }
}

#[cfg(all(target_arch = "wasm32", target_feature = "simd128"))]
#[inline(always)]
fn filter_pair_steady(l: &mut [f32], r: &mut [f32], co: &Coefs, sl: &mut BState, sr: &mut BState) {
    if relaxed_enabled() {
        unsafe { filter_pair_steady_relaxed(l, r, co, sl, sr) }
        return;
    }
    unsafe {
        use core::arch::wasm32::*;
        let b0 = f64x2_splat(co.b0);
        let b1 = f64x2_splat(co.b1);
        let b2 = f64x2_splat(co.b2);
        let a1 = f64x2_splat(co.a1);
        let a2 = f64x2_splat(co.a2);
        let mut x1 = f64x2_replace_lane::<1>(f64x2_splat(sl.x1), sr.x1);
        let mut x2 = f64x2_replace_lane::<1>(f64x2_splat(sl.x2), sr.x2);
        let mut y1 = f64x2_replace_lane::<1>(f64x2_splat(sl.y1), sr.y1);
        let mut y2 = f64x2_replace_lane::<1>(f64x2_splat(sl.y2), sr.y2);
        for (lv, rv) in l.iter_mut().zip(r.iter_mut()) {
            let x = f64x2_replace_lane::<1>(f64x2_splat(*lv as f64), *rv as f64);
            // Same association order as biquad_df1, per lane.
            let y = f64x2_sub(
                f64x2_sub(
                    f64x2_add(f64x2_add(f64x2_mul(b0, x), f64x2_mul(b1, x1)), f64x2_mul(b2, x2)),
                    f64x2_mul(a1, y1),
                ),
                f64x2_mul(a2, y2),
            );
            x2 = x1;
            x1 = x;
            y2 = y1;
            y1 = y;
            *lv = f64x2_extract_lane::<0>(y) as f32;
            *rv = f64x2_extract_lane::<1>(y) as f32;
        }
        sl.x1 = f64x2_extract_lane::<0>(x1);
        sr.x1 = f64x2_extract_lane::<1>(x1);
        sl.x2 = f64x2_extract_lane::<0>(x2);
        sr.x2 = f64x2_extract_lane::<1>(x2);
        sl.y1 = f64x2_extract_lane::<0>(y1);
        sr.y1 = f64x2_extract_lane::<1>(y1);
        sl.y2 = f64x2_extract_lane::<0>(y2);
        sr.y2 = f64x2_extract_lane::<1>(y2);
    }
}

#[cfg(not(all(target_arch = "wasm32", target_feature = "simd128")))]
#[inline(always)]
fn filter_pair_steady(l: &mut [f32], r: &mut [f32], co: &Coefs, sl: &mut BState, sr: &mut BState) {
    for (lv, rv) in l.iter_mut().zip(r.iter_mut()) {
        let yl = biquad_df1(*lv as f64, co, sl);
        let yr = biquad_df1(*rv as f64, co, sr);
        *lv = yl as f32;
        *rv = yr as f32;
    }
}

#[derive(Clone, Copy)]
struct Ramp {
    current: Coefs,
    target: Coefs,
    step: Coefs,
    remaining: u32,
}

impl Ramp {
    fn new(v: Coefs) -> Ramp {
        Ramp { current: v, target: v, step: Coefs::default(), remaining: 0 }
    }
    fn snap(&mut self, v: Coefs) {
        self.current = v;
        self.target = v;
        self.step = Coefs::default();
        self.remaining = 0;
    }
    fn retarget(&mut self, v: Coefs, frames: u32) {
        self.target = v;
        let d = frames as f64;
        self.step = Coefs {
            b0: (v.b0 - self.current.b0) / d,
            b1: (v.b1 - self.current.b1) / d,
            b2: (v.b2 - self.current.b2) / d,
            a1: (v.a1 - self.current.a1) / d,
            a2: (v.a2 - self.current.a2) / d,
        };
        self.remaining = frames;
    }
    fn processing_required(&self) -> bool {
        self.remaining != 0 || !self.current.is_identity()
    }
    fn value(&self, frame: usize) -> Coefs {
        let elapsed = (frame + 1) as u32;
        if elapsed >= self.remaining {
            return self.target;
        }
        let o = elapsed as f64;
        Coefs {
            b0: self.current.b0 + self.step.b0 * o,
            b1: self.current.b1 + self.step.b1 * o,
            b2: self.current.b2 + self.step.b2 * o,
            a1: self.current.a1 + self.step.a1 * o,
            a2: self.current.a2 + self.step.a2 * o,
        }
    }
    fn advance(&mut self, frames: usize) {
        if frames as u32 >= self.remaining {
            self.current = self.target;
            self.step = Coefs::default();
            self.remaining = 0;
        } else {
            let o = frames as f64;
            self.current.b0 += self.step.b0 * o;
            self.current.b1 += self.step.b1 * o;
            self.current.b2 += self.step.b2 * o;
            self.current.a1 += self.step.a1 * o;
            self.current.a2 += self.step.a2 * o;
            self.remaining -= frames as u32;
        }
    }
}

/// Linear gain ramp with upstream Volume semantics (advance per frame).
#[derive(Clone, Copy)]
struct GainRamp {
    current: f64,
    target: f64,
    step: f64,
    remaining: u32,
}

impl GainRamp {
    fn new(v: f64) -> GainRamp {
        GainRamp { current: v, target: v, step: 0.0, remaining: 0 }
    }
    fn snap(&mut self, v: f64) {
        self.current = v;
        self.target = v;
        self.step = 0.0;
        self.remaining = 0;
    }
    fn retarget(&mut self, v: f64, frames: u32) {
        self.target = v;
        self.step = (v - self.current) / frames as f64;
        self.remaining = frames;
    }
    #[inline(always)]
    fn advance(&mut self) -> f64 {
        if self.remaining != 0 {
            self.current += self.step;
            self.remaining -= 1;
            if self.remaining == 0 {
                self.current = self.target;
            }
        }
        self.current
    }
    fn value(&self, frame: usize) -> f64 {
        let elapsed = (frame + 1) as u32;
        if elapsed >= self.remaining {
            self.target
        } else {
            self.current + self.step * elapsed as f64
        }
    }
    fn advance_block(&mut self, frames: usize) {
        if frames as u32 >= self.remaining {
            self.current = self.target;
            self.step = 0.0;
            self.remaining = 0;
        } else {
            self.current += self.step * frames as f64;
            self.remaining -= frames as u32;
        }
    }
}

// ---------------------------------------------------------------------------
// PEQ coefficient design (1:1 port of upstream peq_coefficients.h)
// ---------------------------------------------------------------------------

/// Returns None when the band is bypassed (upstream `makePeqCoefficients`
/// false), otherwise the normalized biquad coefficients.
fn make_peq_coefficients(
    gain_db_value: f64,
    type_value: f64,
    frequency_value: f64,
    q_value: f64,
    enabled_value: f64,
    sample_rate: f64,
) -> Option<Coefs> {
    const PI: f64 = 3.141592653589793;
    const TWO_PI: f64 = 6.283185307179586;
    const BYPASS_THRESHOLD: f64 = 0.01;
    const A0_THRESHOLD: f64 = 1.0e-8;
    let ty = type_value as i32;
    if enabled_value < 0.5 {
        return None;
    }
    let gain_db = gain_db_value;
    let gain_abs = if gain_db < 0.0 { -gain_db } else { gain_db };
    let response_without_gain = ty == 1 || ty == 2 || ty == 5 || ty == 6 || ty == 7;
    if gain_abs < BYPASS_THRESHOLD && !response_without_gain {
        return None;
    }
    let mut q = q_value;
    if (ty == 3 || ty == 4) && q > 2.0 {
        q = 2.0;
    }
    if q < 0.1 {
        q = 0.1;
    }
    let a = 10.0f64.powf(0.025 * gain_db);
    let w0 = frequency_value * TWO_PI / sample_rate;
    let clamped_w0 = if w0 < 1.0e-6 {
        1.0e-6
    } else if w0 > PI - 1.0e-6 {
        PI - 1.0e-6
    } else {
        w0
    };
    let cosine = clamped_w0.cos();
    let sine = clamped_w0.sin();
    let alpha = sine / (2.0 * q);
    let neg_two_cos = -2.0 * cosine;
    let (b0, b1, b2, a0, a1, a2) = match ty {
        0 => {
            let aa = alpha * a;
            let ao = alpha / a;
            (1.0 + aa, neg_two_cos, 1.0 - aa, 1.0 + ao, neg_two_cos, 1.0 - ao)
        }
        1 => {
            let omc = 1.0 - cosine;
            (omc * 0.5, omc, omc * 0.5, 1.0 + alpha, neg_two_cos, 1.0 - alpha)
        }
        2 => {
            let opc = 1.0 + cosine;
            (opc * 0.5, -opc, opc * 0.5, 1.0 + alpha, neg_two_cos, 1.0 - alpha)
        }
        3 | 4 => {
            let sqrt_a = a.max(0.0).sqrt();
            let tsaa = 2.0 * sqrt_a * alpha;
            let ap1 = a + 1.0;
            let am1 = a - 1.0;
            if ty == 3 {
                let c1 = ap1 - am1 * cosine;
                let c2 = ap1 + am1 * cosine;
                (
                    a * (c1 + tsaa),
                    2.0 * a * (am1 - ap1 * cosine),
                    a * (c1 - tsaa),
                    c2 + tsaa,
                    -2.0 * (am1 + ap1 * cosine),
                    c2 - tsaa,
                )
            } else {
                let c1 = ap1 + am1 * cosine;
                let c2 = ap1 - am1 * cosine;
                (
                    a * (c1 + tsaa),
                    -2.0 * a * (am1 + ap1 * cosine),
                    a * (c1 - tsaa),
                    c2 + tsaa,
                    2.0 * (am1 - ap1 * cosine),
                    c2 - tsaa,
                )
            }
        }
        5 => (alpha, 0.0, -alpha, 1.0 + alpha, neg_two_cos, 1.0 - alpha),
        6 => (1.0, neg_two_cos, 1.0, 1.0 + alpha, neg_two_cos, 1.0 - alpha),
        7 => (1.0 - alpha, neg_two_cos, 1.0 + alpha, 1.0 + alpha, neg_two_cos, 1.0 - alpha),
        _ => return None,
    };
    if a0.abs() < A0_THRESHOLD {
        return None;
    }
    let inv = 1.0 / a0;
    Some(Coefs { b0: b0 * inv, b1: b1 * inv, b2: b2 * inv, a1: a1 * inv, a2: a2 * inv })
}

// ---------------------------------------------------------------------------
// Channel routing (upstream engine channel specs)
// ---------------------------------------------------------------------------

/// -2 = all channels, 0..=15 = single channel, >= 16 = stereo pair.
fn routed_channels(spec: i32, total: usize) -> (usize, usize) {
    if spec == -2 {
        return (0, total);
    }
    if spec >= 16 {
        let first = ((spec as usize) - 16) * 2;
        return (first.min(total.saturating_sub(1)), 2.min(total));
    }
    if spec >= 0 {
        let first = spec as usize;
        if first < total {
            return (first, 1);
        }
        return (0, total);
    }
    // -1 and other negatives: stereo pair at 0.
    (0, 2.min(total))
}

// ---------------------------------------------------------------------------
// Ops
// ---------------------------------------------------------------------------

const PEQ_BANDS: usize = 15;

struct Band {
    ramp: Ramp,
    prev_freq: f32,
    prev_gain: f32,
    prev_q: f32,
    prev_type: f32,
    prev_enabled: f32,
}

impl Band {
    fn new() -> Band {
        Band {
            ramp: Ramp::new(Coefs::identity()),
            prev_freq: f32::NAN,
            prev_gain: f32::NAN,
            prev_q: f32::NAN,
            prev_type: f32::NAN,
            prev_enabled: f32::NAN,
        }
    }
}

#[derive(Clone, Copy)]
struct DelayRamp {
    current: f64,
    target: f64,
    step: f64,
    remaining: u32,
}

impl DelayRamp {
    fn new(v: f64) -> DelayRamp {
        DelayRamp { current: v, target: v, step: 0.0, remaining: 0 }
    }
    fn snap(&mut self, v: f64) {
        self.current = v;
        self.target = v;
        self.step = 0.0;
        self.remaining = 0;
    }
    fn retarget(&mut self, v: f64, frames: u32) {
        if v == self.target {
            return;
        }
        self.target = v;
        self.remaining = frames;
        self.step = (self.target - self.current) / frames as f64;
    }
    fn value(&self, frame: usize) -> f64 {
        let elapsed = (frame + 1) as u32;
        if elapsed >= self.remaining {
            self.target
        } else {
            self.current + self.step * elapsed as f64
        }
    }
    fn advance(&mut self, frames: usize) {
        if frames as u32 >= self.remaining {
            self.current = self.target;
            self.remaining = 0;
            self.step = 0.0;
        } else {
            self.current += self.step * frames as f64;
            self.remaining -= frames as u32;
        }
    }
}

struct PeqOp {
    params: Vec<f64>,
    bands: [Band; PEQ_BANDS],
    states: Vec<BState>, // band * MAX_CHANNELS + channel
    master: GainRamp,
    prev_master: f32,
}

struct TiltOp {
    params: Vec<f64>,
    low: Ramp,
    high: Ramp,
    low_step: Coefs,
    high_step: Coefs,
    states: Vec<BState>, // 2 coefs * channels
    last_pivot: f32,
    last_slope: f32,
    initialized: bool,
}

struct CrossfeedOp {
    params: Vec<f64>,
    delay_l: Vec<f32>,
    delay_r: Vec<f32>,
    delay_pos: usize,
    delay: DelayRamp,
    delay_initialized: bool,
    lp_l: f64,
    lp_r: f64,
    sample_rate: f64,
}

#[derive(Clone)]
struct MatrixOp {
    params: Vec<f64>, // mode, swap, midGainDb, sideGainDb
    mid: GainRamp,
    side: GainRamp,
}

struct DelayOp {
    params: Vec<f64>,
    max_samples: usize,
    buffer: Vec<f32>, // 2 * max
    pos: usize,
    delay: DelayRamp,
    initialized: bool,
}

struct IrOp {
    params: Vec<f64>, // wet_lin, dry_lin, pre_samples
    convolver: Convolver,
    wet: GainRamp,
    dry: GainRamp,
    pre_delay: Vec<f32>, // 2 * pre_len
    pre_len: usize,
    pre_pos: usize,
    pre_ramp: DelayRamp,
    dry_delay: Vec<f32>, // 2 * (latency + 1)
    dry_len: usize,
    dry_pos: usize,
    latency: usize,
    in_step: bool,
    wet_in: [Vec<f32>; 2],
    wet_out: [Vec<f32>; 2],
}

enum Op {
    Volume { ch: i32, params: Vec<f64>, gain: GainRamp },
    Balance { ch: i32, params: Vec<f64>, gain: GainRamp },
    Blend { ch: i32, params: Vec<f64>, gain: GainRamp },
    Tilt { ch: i32, op: TiltOp },
    Peq { ch: i32, op: PeqOp },
    Crossfeed { ch: i32, op: CrossfeedOp },
    Matrix { ch: i32, op: MatrixOp },
    Mute { ch: i32 },
    Polarity { ch: i32 },
    Delay { ch: i32, op: DelayOp },
    TimeAlign { ch: i32, op: DelayOp },
    HiPass { ch: i32, params: Vec<f64>, ramp: Ramp, states: Vec<BState> },
    Limiter { ch: i32, op: limiter::Limiter },
    LoPass { ch: i32, params: Vec<f64>, ramp: Ramp, states: Vec<BState> },
    Ir { ch: i32, op: IrOp },
}

struct Scratch {
    audio: [f32; MAX_CHANNELS * MAX_FRAMES],
}

/// Working memory of `process`, kept between calls: zeroing it on the stack
/// every call cost more than the short ops themselves.
struct Work {
    buf: [f32; MAX_CHANNELS * MAX_FRAMES],
    scratch: Scratch,
    /// For the cascades.
    pairs: Vec<cascade::V2>,
}

/// Consecutive PEQ and tilt ops, which run as one cascade while no coefficient ramps.
struct Run {
    ops: core::ops::Range<usize>,
    cascade: cascade::Cascade,
}

impl Run {
    fn all(ops: &[Op]) -> Vec<Run> {
        let bands = |i: usize| match ops.get(i) {
            Some(Op::Peq { .. }) => PEQ_BANDS,
            Some(Op::Tilt { .. }) => 2,
            _ => 0,
        };
        let starts = (0..ops.len()).filter(|&i| bands(i) > 0 && (i == 0 || bands(i - 1) == 0));
        starts
            .map(|start| {
                let end = (start..).find(|&i| bands(i) == 0).unwrap();
                Run { ops: start..end, cascade: cascade::Cascade::new((start..end).map(bands).sum()) }
            })
            .collect()
    }

    /// Loads the filters if they are not and may be: not while something ramps.
    fn ready(&mut self, ops: &[Op]) -> bool {
        if self.cascade.loaded() {
            return true;
        }
        let ops = &ops[self.ops.clone()];
        if !ops.iter().all(Op::ramps_idle) {
            return false;
        }
        self.cascade.begin();
        for (index, op) in ops.iter().enumerate() {
            let (first, count) = routed_channels(op.channel_spec(), MAX_CHANNELS);
            let mut push = |band: usize, ramp: &Ramp, states: &[BState]| {
                if ramp.processing_required() {
                    self.cascade.push(&ramp.target, first, count, index, band * MAX_CHANNELS, states);
                }
            };
            match op {
                Op::Peq { op, .. } => {
                    op.bands.iter().enumerate().for_each(|(band, b)| push(band, &b.ramp, &op.states));
                    self.cascade.push_gain(op.master.current, first, count);
                }
                Op::Tilt { op, .. } => {
                    push(0, &op.low, &op.states);
                    push(1, &op.high, &op.states);
                }
                _ => {}
            }
        }
        true
    }

    fn settle(&mut self, ops: &mut [Op]) {
        let ops = &mut ops[self.ops.clone()];
        self.cascade.settle(|index, slot, state| {
            match &mut ops[index] {
                Op::Peq { op, .. } => op.states[slot] = state,
                Op::Tilt { op, .. } => op.states[slot] = state,
                _ => {}
            }
        });
    }
}

struct Engine {
    sample_rate: f64,
    ops: Vec<Op>,
    /// Has the state of its PEQs while loaded: `settle` before touching them.
    runs: Vec<Run>,
    work: Box<Work>,
    /// Consecutive all-zero input frames seen by `process` (saturating).
    /// Drives the engine silence bypass: once the run covers every op's
    /// tail span and all recursive states have decayed, skipping the ops
    /// is exact (state is flushed zero; omitted zero frames are inert).
    silent_run: u64,
    /// Longest flush span over all ops (IR tail + stage spans, delay-line
    /// lengths, pre/dry delay lengths) in frames. See `Op::tail_frames`.
    tail_frames: u64,
}

impl Engine {
    fn settle(&mut self) {
        for run in &mut self.runs {
            run.settle(&mut self.ops);
        }
    }
}

static mut ENGINE: Option<Engine> = None;

fn engine() -> Option<&'static mut Engine> {
    unsafe { ENGINE.as_mut() }
}

const TRANSITION_SECONDS: f64 = 0.005;

fn transition_frames(sample_rate: f64) -> u32 {
    (sample_rate * TRANSITION_SECONDS).ceil().max(1.0) as u32
}

// ---------------------------------------------------------------------------
// ABI: load / patch / process / reset
// ---------------------------------------------------------------------------

/// The previous engine is freed first, so that both never take memory at once.
/// A length of 0 only frees it.
#[cfg_attr(feature = "ffi", no_mangle)]
pub extern "C" fn load_program(byte_len: u32) -> u32 {
    unsafe { ENGINE = None };
    let len = (byte_len as usize).min(PROGRAM_CAPACITY);
    if len < 12 * 4 {
        return 1;
    }
    let bytes = unsafe { core::slice::from_raw_parts(core::ptr::addr_of!(PROGRAM) as *const u8, len) };
    match parse_program(bytes) {
        Some(engine) => {
            unsafe { ENGINE = Some(engine) };
            0
        }
        None => 2,
    }
}

#[cfg_attr(feature = "ffi", no_mangle)]
pub extern "C" fn patch_params(op_index: u32, offset: u32, values_ptr: *const f64, count: u32) -> u32 {
    let Some(engine) = engine() else { return 1 };
    engine.settle();
    let Some(op) = engine.ops.get_mut(op_index as usize) else { return 2 };
    let values = unsafe { core::slice::from_raw_parts(values_ptr, count as usize) };
    match op.params_mut() {
        Some(p) => {
            let o = offset as usize;
            if o + values.len() > p.len() {
                return 3;
            }
            p[o..o + values.len()].copy_from_slice(values);
            op.refresh(true, engine.sample_rate);
            0
        }
        None => 3,
    }
}

#[cfg_attr(feature = "ffi", no_mangle)]
pub extern "C" fn latency_samples() -> u32 {
    let Some(engine) = engine() else { return 0 };
    for op in &engine.ops {
        if let Op::Ir { op, .. } = op {
            return op.latency as u32;
        }
    }
    0
}

#[cfg_attr(feature = "ffi", no_mangle)]
pub extern "C" fn op_count() -> u32 {
    engine().map(|e| e.ops.len() as u32).unwrap_or(0)
}

#[cfg_attr(feature = "ffi", no_mangle)]
pub extern "C" fn op_kind(index: u32) -> i32 {
    let Some(engine) = engine() else { return -1 };
    match engine.ops.get(index as usize) {
        Some(Op::Volume { .. }) => OP_VOLUME as i32,
        Some(Op::Balance { .. }) => OP_BALANCE as i32,
        Some(Op::Blend { .. }) => OP_BLEND as i32,
        Some(Op::Tilt { .. }) => OP_TILT as i32,
        Some(Op::Peq { .. }) => OP_PEQ as i32,
        Some(Op::Crossfeed { .. }) => OP_CROSSFEED as i32,
        Some(Op::Ir { .. }) => OP_IR as i32,
        Some(Op::Matrix { .. }) => OP_MATRIX as i32,
        Some(Op::Mute { .. }) => OP_MUTE as i32,
        Some(Op::Polarity { .. }) => OP_POLARITY as i32,
        Some(Op::Delay { .. }) => OP_DELAY as i32,
        Some(Op::TimeAlign { .. }) => OP_TIME_ALIGN as i32,
        Some(Op::HiPass { .. }) => OP_HIPASS as i32,
        Some(Op::LoPass { .. }) => OP_LOPASS as i32,
        Some(Op::Limiter { .. }) => OP_LIMITER as i32,
        None => -1,
    }
}

#[cfg_attr(feature = "ffi", no_mangle)]
pub extern "C" fn op_param(index: u32, param: u32) -> f64 {
    let Some(engine) = engine() else { return f64::NAN };
    let Some(op) = engine.ops.get(index as usize) else { return f64::NAN };
    match op {
        Op::Volume { params, .. }
        | Op::Balance { params, .. }
        | Op::Blend { params, .. }
        | Op::HiPass { params, .. }
        | Op::LoPass { params, .. } => params.get(param as usize).copied().unwrap_or(f64::NAN),
        Op::Tilt { op, .. } => op.params.get(param as usize).copied().unwrap_or(f64::NAN),
        Op::Peq { op, .. } => op.params.get(param as usize).copied().unwrap_or(f64::NAN),
        Op::Crossfeed { op, .. } => op.params.get(param as usize).copied().unwrap_or(f64::NAN),
        Op::Ir { op, .. } => op.params.get(param as usize).copied().unwrap_or(f64::NAN),
        Op::Matrix { op, .. } => op.params.get(param as usize).copied().unwrap_or(f64::NAN),
        Op::Delay { op, .. } | Op::TimeAlign { op, .. } => op.params.get(param as usize).copied().unwrap_or(f64::NAN),
        Op::Limiter { op, .. } => op.params.get(param as usize).copied().unwrap_or(f64::NAN),
        Op::Mute { .. } | Op::Polarity { .. } => f64::NAN,
    }
}

#[cfg_attr(feature = "ffi", no_mangle)]
pub extern "C" fn debug_ir(index: u32) -> f64 {
    let Some(engine) = engine() else { return -1.0 };
    for op in &engine.ops {
        if let Op::Ir { op, .. } = op {
            return match index {
                0 => op.convolver.head_tap(0) as f64,
                1 => op.convolver.path_count() as f64,
                2 => op.convolver.stage_count() as f64,
                3 => op.convolver.pos() as f64,
                _ => -2.0,
            };
        }
    }
    -3.0
}

#[cfg_attr(feature = "ffi", no_mangle)]
pub extern "C" fn reset() {
    let Some(engine) = engine() else { return };
    engine.silent_run = 0;
    engine.settle();
    for op in &mut engine.ops {
        op.reset();
    }
}

/// Compiles a Chain-v1 JSON document into briq program bytes
/// (js/briq-program.js replacement; gated byte-identical).
/// doc_ptr/doc_len: UTF-8 JSON. topology_in < 0 = derive from ir_channels.
/// meta_out (f64[5]): [op_count, param_count, ir_present, latency, topology].
/// ops_out (u32[n_ops*4]): kind, channel_spec, param_ofs, param_count each.
/// Returns total program bytes needed (write happens when buffers fit),
/// or -1 when the JS compiler would return null.
#[cfg_attr(feature = "ffi", no_mangle)]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn compile_program(
    doc_ptr: *const u8,
    doc_len: u32,
    sample_rate: f64,
    ir_channels: i32,
    ir_frames: i32,
    topology_in: i32,
    out_ptr: *mut u8,
    out_cap: u32,
    ops_ptr: *mut u32,
    ops_cap_words: u32,
    meta_ptr: *mut f64,
) -> i32 {
    if doc_ptr.is_null() || meta_ptr.is_null() {
        return -1;
    }
    let doc = core::slice::from_raw_parts(doc_ptr, doc_len as usize);
    let Some(compiled) = compiler::compile_program(doc, sample_rate, ir_channels, ir_frames, topology_in) else {
        return -1;
    };
    // Recover header fields for meta (latency at word 8, topology word 10).
    let words: Vec<u32> = compiled
        .bytes
        .chunks_exact(4)
        .map(|c| u32::from_le_bytes([c[0], c[1], c[2], c[3]]))
        .collect();
    let ir_present = words[5] as f64;
    let latency = words[8] as f64;
    let topology = words[10] as f64;
    let meta = core::slice::from_raw_parts_mut(meta_ptr, 5);
    meta[0] = compiled.ops.len() as f64;
    meta[1] = compiled.params.len() as f64;
    meta[2] = ir_present;
    meta[3] = latency;
    meta[4] = topology;
    if !ops_ptr.is_null() && (ops_cap_words as usize) >= compiled.ops.len() * 4 {
        let ops_out = core::slice::from_raw_parts_mut(ops_ptr, compiled.ops.len() * 4);
        for (i, op) in compiled.ops.iter().enumerate() {
            ops_out[i * 4..i * 4 + 4].copy_from_slice(op);
        }
    }
    if !out_ptr.is_null() && (out_cap as usize) >= compiled.bytes.len() {
        let out = core::slice::from_raw_parts_mut(out_ptr, compiled.bytes.len());
        out.copy_from_slice(&compiled.bytes);
    }
    compiled.bytes.len() as i32
}

/// `in_ptr` / `out_ptr`: 2 channels x MAX_FRAMES f32, channel-major,
/// deinterleaved (channel stride = MAX_FRAMES).
#[cfg_attr(feature = "ffi", no_mangle)]
pub unsafe extern "C" fn process(in_ptr: *const f32, out_ptr: *mut f32, frames: u32) {
    let frames = (frames as usize).min(MAX_FRAMES);
    if frames == 0 {
        return;
    }
    let src = core::slice::from_raw_parts(in_ptr, MAX_CHANNELS * MAX_FRAMES);
    let dst = core::slice::from_raw_parts_mut(out_ptr, MAX_CHANNELS * MAX_FRAMES);
    // Only the live frames of each channel are copied (ops never read past
    // `frames` in a channel stride).
    let live = |c: usize| c * MAX_FRAMES..c * MAX_FRAMES + frames;
    let Some(Engine { sample_rate, ops, runs, work, silent_run, tail_frames }) = engine() else {
        for c in 0..MAX_CHANNELS {
            dst[live(c)].copy_from_slice(&src[live(c)]);
        }
        return;
    };
    let Work { buf, scratch, pairs } = &mut **work;
    for c in 0..MAX_CHANNELS {
        buf[live(c)].copy_from_slice(&src[live(c)]);
    }
    // Engine silence bypass: with an all-zero input block, a silent run
    // covering every op's tail span, all recursive states decayed below
    // SILENCE_STATE_EPS and no ramp pending, every op would map the
    // zero block to itself — skip the loop (state flushed to exact
    // zero first, so frozen state stays identical to processed zeros).
    // Any nonzero sample, pending ramp or undecayed state returns to
    // the normal path immediately. `buf` already holds the zero input,
    // so the output copy below emits zeros unchanged.
    let input_silent = (0..MAX_CHANNELS).all(|c| block_all_zero(&buf[live(c)]));
    let bypass = if input_silent {
        // Gate on the run completed by *previous* blocks: the tail
        // frames must have been processed through the ops (flushing
        // delay lines/convolver rings) before any block is skipped.
        let mut ready = *silent_run >= *tail_frames;
        if ready {
            for run in runs.iter_mut() {
                run.settle(ops);
            }
            ready = ops.iter().all(|op| op.ramps_idle() && op.states_silent());
        }
        *silent_run = silent_run.saturating_add(frames as u64);
        ready
    } else {
        *silent_run = 0;
        false
    };
    if bypass {
        for op in ops.iter_mut() {
            op.flush_silent_states();
        }
    } else {
        let (mut i, mut next) = (0, runs.iter_mut().peekable());
        while i < ops.len() {
            let (gains, end) = settled_gains(ops, i);
            if end > i {
                for (channel, gain) in buf.chunks_exact_mut(MAX_FRAMES).zip(gains) {
                    let gain = gain as f32;
                    if gain != 1.0 {
                        scale_f32_in_place(&mut channel[..frames], gain);
                    }
                }
                i = end;
                continue;
            }
            if let Some(run) = next.next_if(|run| run.ops.start == i) {
                if run.ready(ops) {
                    let (l, r) = buf.split_at_mut(MAX_FRAMES);
                    let (gains, end) = settled_gains(ops, run.ops.end);
                    run.cascade.run(&mut l[..frames], &mut r[..frames], gains, pairs);
                    i = end;
                    continue;
                }
            }
            ops[i].process(buf, MAX_CHANNELS, frames, scratch, *sample_rate);
            i += 1;
        }
    }
    for c in 0..MAX_CHANNELS {
        dst[live(c)].copy_from_slice(&buf[live(c)]);
    }
}

/// The ops from `start` on that only scale the channels, by gains that do not ramp:
/// their product, and where they end.
fn settled_gains(ops: &[Op], start: usize) -> ([f64; MAX_CHANNELS], usize) {
    let mut gains = [1.0; MAX_CHANNELS];
    let mut end = start;
    for op in &ops[start..] {
        let each = match op {
            Op::Volume { gain, .. } if gain.remaining == 0 => [gain.current; 2],
            Op::Balance { gain, .. } if gain.remaining == 0 => [1.0 - gain.current.max(0.0), 1.0 + gain.current.min(0.0)],
            Op::Polarity { .. } => [-1.0; 2],
            Op::Mute { .. } => [0.0; 2],
            _ => break,
        };
        let (first, count) = routed_channels(op.channel_spec(), MAX_CHANNELS);
        // Balance needs both channels.
        if count == MAX_CHANNELS || !matches!(op, Op::Balance { .. }) {
            for (c, gain) in each.into_iter().enumerate().take(count) {
                gains[first + c] *= gain;
            }
        }
        end += 1;
    }
    (gains, end)
}

// ---------------------------------------------------------------------------
// Program parsing
// ---------------------------------------------------------------------------

struct Reader<'a> {
    words: &'a [u32],
    pos: usize,
}

impl<'a> Reader<'a> {
    fn u32(&mut self) -> Option<u32> {
        let v = *self.words.get(self.pos)?;
        self.pos += 1;
        Some(v)
    }
    fn i32(&mut self) -> Option<i32> {
        self.u32().map(|v| v as i32)
    }
    fn f32(&mut self) -> Option<f32> {
        self.u32().map(f32::from_bits)
    }
}

fn parse_program(bytes: &[u8]) -> Option<Engine> {
    if bytes.len() % 4 != 0 {
        return None;
    }
    let words: Vec<u32> = bytes
        .chunks_exact(4)
        .map(|c| u32::from_le_bytes([c[0], c[1], c[2], c[3]]))
        .collect();
    let mut r = Reader { words: &words, pos: 0 };
    if r.u32()? != MAGIC || r.u32()? != 1 {
        return None;
    }
    let max_frames = (r.u32()? as usize).min(MAX_FRAMES);
    let op_count = r.u32()? as usize;
    let param_count = r.u32()? as usize;
    let flags = r.u32()?;
    let ir_channels = r.u32()? as usize;
    let ir_frames = r.u32()? as usize;
    let latency = r.u32()? as usize;
    let sample_rate = r.f32()? as f64;
    let topology = r.u32()?;
    let _reserved = r.u32()?;
    if op_count > 256 || sample_rate <= 0.0 {
        return None;
    }
    let mut records = Vec::with_capacity(op_count);
    for _ in 0..op_count {
        let kind = r.u32()?;
        let ch = r.i32()?;
        let pofs = r.u32()? as usize;
        let pcount = r.u32()? as usize;
        let _aux0 = r.u32()?;
        let _aux1 = r.u32()?;
        let _aux2 = r.u32()?;
        let _aux3 = r.u32()?;
        records.push((kind, ch, pofs, pcount));
    }
    let mut params = Vec::with_capacity(param_count);
    for _ in 0..param_count {
        params.push(r.u64_as_f64()?);
    }
    let timing = timing(latency, HOST_BLOCK.load(core::sync::atomic::Ordering::Relaxed));
    let mut ops = Vec::with_capacity(op_count);
    for (kind, ch, pofs, pcount) in records {
        let p = params.get(pofs..pofs + pcount)?.to_vec();
        let mut op = build_op(kind, ch, p, sample_rate, &mut ConvolverCtx {
            ir_channels,
            ir_frames,
            timing,
            topology,
            has_ir: flags & 1 != 0,
        })?;
        op.refresh(false, sample_rate);
        ops.push(op);
    }
    let _ = max_frames;
    if flags & 1 != 0 && ir_channels > 0 && ir_frames > 0 {
        if unsafe { IR_STAGING.len() } < ir_channels * ir_frames {
            return None;
        }
        let ir = unsafe { core::slice::from_raw_parts(IR_STAGING.as_ptr(), ir_channels * ir_frames) };
        for op in &mut ops {
            if let Op::Ir { op, .. } = op {
                op.convolver.load_ir(ir);
            }
        }
    }
    unsafe { IR_STAGING = Vec::new() };
    let tail_frames = ops.iter().map(Op::tail_frames).max().unwrap_or(0);
    let runs = Run::all(&ops);
    let work = Box::new(Work {
        buf: [0.0; MAX_CHANNELS * MAX_FRAMES],
        scratch: Scratch { audio: [0.0; MAX_CHANNELS * MAX_FRAMES] },
        pairs: vec![cascade::zero(); if runs.is_empty() { 0 } else { MAX_FRAMES }],
    });
    Some(Engine { sample_rate, ops, runs, work, silent_run: 0, tail_frames })
}

impl<'a> Reader<'a> {
    fn u64_as_f64(&mut self) -> Option<f64> {
        let lo = self.u32()? as u64;
        let hi = self.u32()? as u64;
        Some(f64::from_bits(lo | (hi << 32)))
    }
}

struct ConvolverCtx {
    ir_channels: usize,
    ir_frames: usize,
    timing: Timing,
    topology: u32,
    has_ir: bool,
}

fn build_op(kind: u32, ch: i32, p: Vec<f64>, fs: f64, ctx: &mut ConvolverCtx) -> Option<Op> {
    match kind {
        OP_VOLUME => {
            let g = 10.0f64.powf(p[0] / 20.0);
            Some(Op::Volume { ch, params: p, gain: GainRamp::new(g) })
        }
        OP_BALANCE => {
            let g = p[0];
            Some(Op::Balance { ch, params: p, gain: GainRamp::new(g) })
        }
        OP_BLEND => {
            let g = p[0] / 100.0;
            Some(Op::Blend { ch, params: p, gain: GainRamp::new(g) })
        }
        OP_TILT => {
            let mut op = TiltOp {
                params: p,
                low: Ramp::new(Coefs::identity()),
                high: Ramp::new(Coefs::identity()),
                low_step: Coefs::default(),
                high_step: Coefs::default(),
                states: vec![BState::default(); 2 * MAX_CHANNELS],
                last_pivot: 0.0,
                last_slope: 0.0,
                initialized: false,
            };
            op.refresh(false, fs);
            Some(Op::Tilt { ch, op })
        }
        OP_PEQ => {
            let mut op = PeqOp {
                params: p,
                bands: std::array::from_fn(|_| Band::new()),
                states: vec![BState::default(); PEQ_BANDS * MAX_CHANNELS],
                master: GainRamp::new(1.0),
                prev_master: f32::NAN,
            };
            op.refresh(false, fs);
            Some(Op::Peq { ch, op })
        }
        OP_CROSSFEED => {
            let size = ((fs * 0.001).ceil() as usize + 1).max(2);
            let mut op = CrossfeedOp {
                params: p,
                delay_l: vec![0.0; size],
                delay_r: vec![0.0; size],
                delay_pos: 0,
                delay: DelayRamp::new(0.0),
                delay_initialized: false,
                lp_l: 0.0,
                lp_r: 0.0,
                sample_rate: fs,
            };
            op.update_delay_ramp();
            Some(Op::Crossfeed { ch, op })
        }
        OP_MATRIX => {
            let mid = 10.0f64.powf(p[2] / 20.0);
            let side = 10.0f64.powf(p[3] / 20.0);
            Some(Op::Matrix {
                ch,
                op: MatrixOp { params: p, mid: GainRamp::new(mid), side: GainRamp::new(side) },
            })
        }
        OP_MUTE => Some(Op::Mute { ch }),
        OP_POLARITY => Some(Op::Polarity { ch }),
        OP_DELAY | OP_TIME_ALIGN => {
            let max = if kind == OP_DELAY {
                (fs * 5.0).ceil() as usize + 1
            } else {
                (fs * 0.5).ceil() as usize + 1
            };
            let mut op = DelayOp {
                params: p,
                max_samples: max,
                buffer: vec![0.0; 2 * max],
                pos: 0,
                delay: DelayRamp::new(0.0),
                initialized: false,
            };
            op.update_delay(fs, kind == OP_TIME_ALIGN);
            if kind == OP_TIME_ALIGN {
                Some(Op::TimeAlign { ch, op })
            } else {
                Some(Op::Delay { ch, op })
            }
        }
        OP_HIPASS | OP_LOPASS => {
            // params: [frequency, q]
            let mut ramp = Ramp::new(Coefs::identity());
            ramp.snap(design_rbj(if kind == OP_HIPASS { 2 } else { 1 }, p[0], 0.0, p[1], fs)?);
            Some(if kind == OP_HIPASS {
                Op::HiPass { ch, params: p, ramp, states: vec![BState::default(); MAX_CHANNELS] }
            } else {
                Op::LoPass { ch, params: p, ramp, states: vec![BState::default(); MAX_CHANNELS] }
            })
        }
        OP_LIMITER => Some(Op::Limiter { ch, op: limiter::Limiter::new(p, fs) }),
        OP_IR => {
            if !ctx.has_ir || ctx.ir_frames == 0 || ctx.ir_channels == 0 {
                return None;
            }
            let paths = topology_paths(ctx.topology, ctx.ir_channels, 2, 2)?;
            let convolver =
                Convolver::new(ctx.ir_channels, ctx.ir_frames, ctx.timing, paths);
            let latency = ctx.timing.latency();
            let pre_len = (fs * 0.5).ceil() as usize + 1;
            let wet = 10.0f64.powf(p[0] / 20.0);
            let dry = if p[1].is_nan() { 0.0 } else { 10.0f64.powf(p[1] / 20.0) };
            Some(Op::Ir {
                ch,
                op: IrOp {
                    params: p,
                    convolver,
                    wet: GainRamp::new(wet),
                    dry: GainRamp::new(dry),
                    pre_delay: vec![0.0; 2 * pre_len],
                    pre_len,
                    pre_pos: 0,
                    pre_ramp: DelayRamp::new(0.0),
                    dry_delay: vec![0.0; 2 * (latency + 1)],
                    dry_len: latency + 1,
                    dry_pos: 0,
                    latency,
                    in_step: matches!(ctx.timing, Timing::InStep(_)),
                    wet_in: [vec![0.0; MAX_FRAMES], vec![0.0; MAX_FRAMES]],
                    wet_out: [vec![0.0; MAX_FRAMES], vec![0.0; MAX_FRAMES]],
                },
            })
        }
        _ => None,
    }
}

/// Upstream true-stereo path mapping: (input, output, ir channel).
fn topology_paths(
    topology: u32,
    ir_channels: usize,
    inputs: usize,
    outputs: usize,
) -> Option<Vec<Path>> {
    match topology {
        1 => {
            // mono IR: every output channel convolved with IR channel 0
            let mut v = Vec::new();
            for c in 0..outputs.min(inputs) {
                v.push(Path { input: c, output: c, ir_channel: 0 });
            }
            Some(v)
        }
        2 => {
            let mut v = Vec::new();
            for c in 0..ir_channels.min(inputs).min(outputs) {
                v.push(Path { input: c, output: c, ir_channel: c });
            }
            Some(v)
        }
        3 => Some(vec![
            Path { input: 0, output: 0, ir_channel: 0 },
            Path { input: 0, output: 1, ir_channel: 1 },
            Path { input: 1, output: 0, ir_channel: 2 },
            Path { input: 1, output: 1, ir_channel: 3 },
        ]),
        _ => None,
    }
}

/// RBJ biquad design (same formulas as the app's js/dsp-utilities.js reference).
/// type: 0 pk, 1 lp, 2 hp, 3 ls, 4 hs, 5 bp, 6 no, 7 ap.
fn design_rbj(ty: i32, f0: f64, gain_db: f64, q: f64, fs: f64) -> Option<Coefs> {
    let fc = f0.clamp(1.0, fs * 0.495);
    let q = q.max(0.05);
    let w0 = 2.0 * std::f64::consts::PI * fc / fs;
    let (sin, cos) = w0.sin_cos();
    let alpha = sin / (2.0 * q);
    let a = 10.0f64.powf(gain_db / 40.0);
    let (b0, b1, b2, a0, a1, a2) = match ty {
        0 => (1.0 + alpha * a, -2.0 * cos, 1.0 - alpha * a, 1.0 + alpha / a, -2.0 * cos, 1.0 - alpha / a),
        1 => {
            let b0 = (1.0 - cos) / 2.0;
            (b0, 1.0 - cos, b0, 1.0 + alpha, -2.0 * cos, 1.0 - alpha)
        }
        2 => {
            let b0 = (1.0 + cos) / 2.0;
            (b0, -(1.0 + cos), b0, 1.0 + alpha, -2.0 * cos, 1.0 - alpha)
        }
        3 => {
            let t = 2.0 * a.sqrt() * alpha;
            (
                a * ((a + 1.0) - (a - 1.0) * cos + t),
                2.0 * a * ((a - 1.0) - (a + 1.0) * cos),
                a * ((a + 1.0) - (a - 1.0) * cos - t),
                (a + 1.0) + (a - 1.0) * cos + t,
                -2.0 * ((a - 1.0) + (a + 1.0) * cos),
                (a + 1.0) + (a - 1.0) * cos - t,
            )
        }
        4 => {
            let t = 2.0 * a.sqrt() * alpha;
            (
                a * ((a + 1.0) + (a - 1.0) * cos + t),
                -2.0 * a * ((a - 1.0) + (a + 1.0) * cos),
                a * ((a + 1.0) + (a - 1.0) * cos - t),
                (a + 1.0) - (a - 1.0) * cos + t,
                2.0 * ((a - 1.0) - (a + 1.0) * cos),
                (a + 1.0) - (a - 1.0) * cos - t,
            )
        }
        5 => (alpha, 0.0, -alpha, 1.0 + alpha, -2.0 * cos, 1.0 - alpha),
        6 => (1.0, -2.0 * cos, 1.0, 1.0 + alpha, -2.0 * cos, 1.0 - alpha),
        7 => (1.0 - alpha, -2.0 * cos, 1.0 + alpha, 1.0 + alpha, -2.0 * cos, 1.0 - alpha),
        _ => return None,
    };
    let inv = 1.0 / a0;
    Some(Coefs { b0: b0 * inv, b1: b1 * inv, b2: b2 * inv, a1: a1 * inv, a2: a2 * inv })
}

// ---------------------------------------------------------------------------
// Op implementations
// ---------------------------------------------------------------------------

impl Op {
    fn params_mut(&mut self) -> Option<&mut Vec<f64>> {
        match self {
            Op::Volume { params, .. }
            | Op::Balance { params, .. }
            | Op::Blend { params, .. }
            | Op::HiPass { params, .. }
            | Op::LoPass { params, .. } => Some(params),
            Op::Tilt { op, .. } => Some(&mut op.params),
            Op::Peq { op, .. } => Some(&mut op.params),
            Op::Crossfeed { op, .. } => Some(&mut op.params),
            Op::Ir { op, .. } => Some(&mut op.params),
            Op::Delay { op, .. } | Op::TimeAlign { op, .. } => Some(&mut op.params),
            Op::Matrix { op, .. } => Some(&mut op.params),
            Op::Limiter { op, .. } => Some(&mut op.params),
            Op::Mute { .. } | Op::Polarity { .. } => None,
        }
    }

    fn refresh(&mut self, ramp: bool, fs: f64) {
        match self {
            Op::Volume { params, gain, .. } => {
                let g = 10.0f64.powf(params[0] / 20.0);
                if ramp {
                    gain.retarget(g, transition_frames(fs));
                } else {
                    gain.snap(g);
                }
            }
            Op::Balance { params, gain, .. } => {
                if ramp {
                    gain.retarget(params[0], transition_frames(fs));
                } else {
                    gain.snap(params[0]);
                }
            }
            Op::Blend { params, gain, .. } => {
                let g = params[0] / 100.0;
                if ramp {
                    gain.retarget(g, transition_frames(fs));
                } else {
                    gain.snap(g);
                }
            }
            Op::Tilt { op, .. } => op.refresh(ramp, fs),
            Op::Peq { op, .. } => op.refresh(ramp, fs),
            Op::Crossfeed { op, .. } => op.update_delay_ramp(),
            Op::Ir { op, .. } => {
                let wet = 10.0f64.powf(op.params[0] / 20.0);
                let dry = if op.params[1].is_nan() { 0.0 } else { 10.0f64.powf(op.params[1] / 20.0) };
                if ramp {
                    op.wet.retarget(wet, transition_frames(fs));
                    op.dry.retarget(dry, transition_frames(fs));
                    op.pre_ramp.retarget(op.params[2], transition_frames(fs));
                } else {
                    op.wet.snap(wet);
                    op.dry.snap(dry);
                    op.pre_ramp.snap(op.params[2]);
                }
            }
            Op::Matrix { op, .. } => {
                let mid = 10.0f64.powf(op.params[2] / 20.0);
                let side = 10.0f64.powf(op.params[3] / 20.0);
                if ramp {
                    op.mid.retarget(mid, transition_frames(fs));
                    op.side.retarget(side, transition_frames(fs));
                } else {
                    op.mid.snap(mid);
                    op.side.snap(side);
                }
            }
            Op::Delay { op, .. } => op.update_delay(fs, false),
            Op::TimeAlign { op, .. } => op.update_delay(fs, true),
            Op::HiPass { params, ramp: r, .. } => {
                if let Some(c) = design_rbj(2, params[0], 0.0, params[1], fs) {
                    if ramp {
                        r.retarget(c, transition_frames(fs))
                    } else {
                        r.snap(c)
                    }
                }
            }
            Op::LoPass { params, ramp: r, .. } => {
                if let Some(c) = design_rbj(1, params[0], 0.0, params[1], fs) {
                    if ramp {
                        r.retarget(c, transition_frames(fs))
                    } else {
                        r.snap(c)
                    }
                }
            }
            Op::Limiter { op, .. } => op.refresh(),
            Op::Mute { .. } | Op::Polarity { .. } => {}
        }
    }

    /// Frames of all-zero input after which this op's finite-history state
    /// (convolver spectra/rings, delay lines) is guaranteed flushed.
    /// Recursive (biquad/one-pole) state is gated separately by
    /// `states_silent`, since its decay has no finite horizon.
    fn tail_frames(&self) -> u64 {
        match self {
            Op::Ir { op, .. } => {
                op.convolver.tail_frames() + op.pre_len as u64 + op.dry_len as u64
            }
            Op::Delay { op, .. } | Op::TimeAlign { op, .. } => op.max_samples as u64,
            Op::Crossfeed { op, .. } => op.delay_l.len() as u64,
            Op::Limiter { op, .. } => op.delay() as u64,
            _ => 0,
        }
    }

    /// True when no coefficient/gain/delay ramp is mid-transition. A ramp
    /// advancing on silent input only matters for coefficient timing, so
    /// the engine bypass requires every ramp idle (patch_params reopens
    /// normal processing by setting `remaining > 0`).
    fn ramps_idle(&self) -> bool {
        match self {
            Op::Volume { gain, .. } | Op::Balance { gain, .. } | Op::Blend { gain, .. } => {
                gain.remaining == 0
            }
            Op::Tilt { op, .. } => op.low.remaining == 0 && op.high.remaining == 0,
            Op::Peq { op, .. } => {
                op.master.remaining == 0 && op.bands.iter().all(|b| b.ramp.remaining == 0)
            }
            Op::Crossfeed { op, .. } => op.delay.remaining == 0,
            Op::Matrix { op, .. } => op.mid.remaining == 0 && op.side.remaining == 0,
            Op::Delay { op, .. } | Op::TimeAlign { op, .. } => op.delay.remaining == 0,
            Op::HiPass { ramp, .. } | Op::LoPass { ramp, .. } => ramp.remaining == 0,
            Op::Ir { op, .. } => {
                op.wet.remaining == 0 && op.dry.remaining == 0 && op.pre_ramp.remaining == 0
            }
            Op::Mute { .. } | Op::Polarity { .. } | Op::Limiter { .. } => true,
        }
    }

    /// True when every recursive (infinite-history) state is below the
    /// silence threshold (`SILENCE_STATE_EPS`, cf. `state_is_silent`).
    /// Finite-history state (delay lines, convolver) is covered by the
    /// engine's `tail_frames` gate instead.
    fn states_silent(&self) -> bool {
        match self {
            Op::Tilt { op, .. } => op.states.iter().all(state_is_silent),
            Op::Peq { op, .. } => op.states.iter().all(state_is_silent),
            Op::Crossfeed { op, .. } => {
                op.lp_l.abs() < SILENCE_STATE_EPS && op.lp_r.abs() < SILENCE_STATE_EPS
            }
            Op::HiPass { states, .. } | Op::LoPass { states, .. } => {
                states.iter().all(state_is_silent)
            }
            Op::Limiter { op, .. } => op.resting(),
            _ => true,
        }
    }

    /// Flushes recursive state to exact zero. Called on entering the
    /// engine silence bypass (states already below `SILENCE_STATE_EPS`),
    /// matching the per-stage silence flushes in `filter_lanes`/tilt.
    fn flush_silent_states(&mut self) {
        match self {
            Op::Tilt { op, .. } => {
                for s in &mut op.states {
                    *s = BState::default();
                }
            }
            Op::Peq { op, .. } => {
                for s in &mut op.states {
                    *s = BState::default();
                }
            }
            Op::Crossfeed { op, .. } => {
                op.lp_l = 0.0;
                op.lp_r = 0.0;
            }
            Op::HiPass { states, .. } | Op::LoPass { states, .. } => {
                for s in states {
                    *s = BState::default();
                }
            }
            _ => {}
        }
    }

    fn reset(&mut self) {
        match self {
            Op::Tilt { op, .. } => {
                for s in &mut op.states {
                    *s = BState::default();
                }
            }
            Op::Peq { op, .. } => {
                for s in &mut op.states {
                    *s = BState::default();
                }
                op.master.snap(10.0f64.powf(op.params[0] / 20.0));
                op.prev_master = f32::NAN;
            }
            Op::Crossfeed { op, .. } => {
                op.delay_l.fill(0.0);
                op.delay_r.fill(0.0);
                op.delay_pos = 0;
                op.lp_l = 0.0;
                op.lp_r = 0.0;
                op.delay_initialized = false;
            }
            Op::Ir { op, .. } => {
                op.convolver.reset();
                op.pre_delay.fill(0.0);
                op.pre_pos = 0;
                op.dry_delay.fill(0.0);
                op.dry_pos = 0;
            }
            Op::Delay { op, .. } | Op::TimeAlign { op, .. } => {
                op.buffer.fill(0.0);
                op.pos = 0;
                op.initialized = false;
            }
            Op::HiPass { states, .. } | Op::LoPass { states, .. } => {
                for s in states {
                    *s = BState::default();
                }
            }
            Op::Limiter { op, .. } => op.reset(),
            _ => {}
        }
    }

    fn process(
        &mut self,
        buf: &mut [f32],
        total_channels: usize,
        frames: usize,
        scratch: &mut Scratch,
        fs: f64,
    ) {
        let spec = self.channel_spec();
        let (first, count) = routed_channels(spec, total_channels);
        // Full stereo ops run directly on `buf` without gathering/scattering through `scratch`.
        let direct = first == 0 && count == MAX_CHANNELS;
        let audio: &mut [f32] = if direct {
            buf
        } else {
            for c in 0..count {
                let src = (first + c) * MAX_FRAMES;
                let dst = c * MAX_FRAMES;
                scratch.audio[dst..dst + frames].copy_from_slice(&buf[src..src + frames]);
            }
            &mut scratch.audio
        };
        let consumed = match self {
            Op::Volume { gain, .. } => {
                for f in 0..frames {
                    let g = gain.advance();
                    for c in 0..count {
                        let i = c * MAX_FRAMES + f;
                        audio[i] = (audio[i] as f64 * g) as f32;
                    }
                }
                true
            }
            Op::Balance { gain, .. } => {
                if count < 2 {
                    false
                } else {
                    for f in 0..frames {
                        let cur = gain.advance();
                        let lg = if cur <= 0.0 { 1.0 } else { 1.0 - cur };
                        let rg = if cur >= 0.0 { 1.0 } else { 1.0 + cur };
                        for c in 0..count {
                            let g = if c & 1 == 0 { lg } else { rg };
                            let i = c * MAX_FRAMES + f;
                            audio[i] = (audio[i] as f64 * g) as f32;
                        }
                    }
                    true
                }
            }
            Op::Blend { gain, .. } => {
                if count < 2 {
                    false
                } else {
                    let (l, r) = audio.split_at_mut(MAX_FRAMES);
                    if gain.remaining == 0 {
                        let (own, other) = (((1.0 + gain.current) * 0.5) as f32, ((1.0 - gain.current) * 0.5) as f32);
                        for (l, r) in l[..frames].iter_mut().zip(&mut r[..frames]) {
                            (*l, *r) = (*l * own + *r * other, *r * own + *l * other);
                        }
                    }
                    for f in if gain.remaining == 0 { 0..0 } else { 0..frames } {
                        let g = gain.advance();
                        let ls = l[f] as f64;
                        let rs = r[f] as f64;
                        let mid = (ls + rs) * 0.5;
                        let side = (ls - rs) * 0.5 * g;
                        l[f] = (mid + side) as f32;
                        r[f] = (mid - side) as f32;
                    }
                    true
                }
            }
            Op::Tilt { op, .. } => {
                op.process(audio, count, frames);
                true
            }
            Op::Peq { op, .. } => {
                op.process(audio, count, frames, fs);
                true
            }
            Op::Crossfeed { op, .. } => {
                if count != 2 {
                    false
                } else {
                    op.process(audio, frames);
                    true
                }
            }
            Op::Matrix { op, .. } => {
                if count != 2 {
                    false
                } else {
                    op.process(audio, frames, fs);
                    true
                }
            }
            Op::Mute { .. } => {
                for c in 0..count {
                    audio[c * MAX_FRAMES..c * MAX_FRAMES + frames].fill(0.0);
                }
                true
            }
            Op::Polarity { .. } => {
                for c in 0..count {
                    for v in audio[c * MAX_FRAMES..c * MAX_FRAMES + frames].iter_mut() {
                        *v = -*v;
                    }
                }
                true
            }
            Op::Delay { op, .. } => {
                op.process(audio, count, frames, fs, false);
                true
            }
            Op::TimeAlign { op, .. } => {
                op.process(audio, count, frames, fs, true);
                true
            }
            Op::HiPass { ramp, states, .. } | Op::LoPass { ramp, states, .. } => {
                for c in 0..count {
                    let st = &mut states[c];
                    for f in 0..frames {
                        let co = ramp.value(f);
                        let i = c * MAX_FRAMES + f;
                        let y = biquad_df1(audio[i] as f64, &co, st);
                        audio[i] = y as f32;
                    }
                }
                ramp.advance(frames);
                true
            }
            Op::Ir { op, .. } => {
                op.process(audio, count, frames);
                true
            }
            Op::Limiter { op, .. } => {
                if count == 2 {
                    let (l, r) = audio.split_at_mut(MAX_FRAMES);
                    op.process(&mut l[..frames], &mut r[..frames]);
                    true
                } else {
                    false
                }
            }
        };
        if consumed && !direct {
            for c in 0..count {
                let dst = (first + c) * MAX_FRAMES;
                let src = c * MAX_FRAMES;
                buf[dst..dst + frames].copy_from_slice(&scratch.audio[src..src + frames]);
            }
        }
    }

    fn channel_spec(&self) -> i32 {
        match self {
            Op::Volume { ch, .. }
            | Op::Balance { ch, .. }
            | Op::Blend { ch, .. }
            | Op::Tilt { ch, .. }
            | Op::Peq { ch, .. }
            | Op::Crossfeed { ch, .. }
            | Op::Matrix { ch, .. }
            | Op::Mute { ch }
            | Op::Polarity { ch }
            | Op::Delay { ch, .. }
            | Op::TimeAlign { ch, .. }
            | Op::HiPass { ch, .. }
            | Op::LoPass { ch, .. }
            | Op::Limiter { ch, .. }
            | Op::Ir { ch, .. } => *ch,
        }
    }
}

impl TiltOp {
    fn refresh(&mut self, ramp: bool, fs: f64) {
        let raw_pivot = self.params[0] as f32;
        let raw_slope = self.params[1] as f32;
        let slope = raw_slope as f64;
        let mut next_low = Coefs::identity();
        let mut next_high = Coefs::identity();
        if slope <= -0.01 || slope >= 0.01 {
            let pivot = (raw_pivot as f64).exp();
            let omega = 2.0 * std::f64::consts::PI * pivot / fs;
            let (sin, cos) = omega.sin_cos();
            next_low = design_shelf(cos, sin, -2.0 * slope, true);
            next_high = design_shelf(cos, sin, 2.0 * slope, false);
        }
        if !self.initialized || !ramp {
            self.low.snap(next_low);
            self.high.snap(next_high);
            self.initialized = true;
        } else {
            let frames = transition_frames(fs);
            set_ramp_step(&mut self.low, next_low, &mut self.low_step, frames);
            set_ramp_step(&mut self.high, next_high, &mut self.high_step, frames);
            self.low.remaining = frames;
            self.high.remaining = frames;
        }
        self.last_pivot = raw_pivot;
        self.last_slope = raw_slope;
    }

    fn process(&mut self, audio: &mut [f32], channels: usize, frames: usize) {
        // Silence fast path (steady state only): decayed states + silent
        // blocks -> flush states, output stays the zero input. No ramp is
        // pending, so coefficient timing is unaffected.
        if self.low.remaining == 0 && self.high.remaining == 0 {
            let (lo, hi) = self.states.split_at(MAX_CHANNELS);
            let all_silent = (0..channels).all(|c| {
                state_is_silent(&lo[c])
                    && state_is_silent(&hi[c])
                    && block_all_zero(&audio[c * MAX_FRAMES..c * MAX_FRAMES + frames])
            });
            if all_silent {
                let (lo, hi) = self.states.split_at_mut(MAX_CHANNELS);
                for c in 0..channels {
                    lo[c] = BState::default();
                    hi[c] = BState::default();
                }
                return;
            }
        }
        // Upstream steps the coefficients before filtering each frame while a
        // transition is active, and keeps per-lane DF1 state.
        for c in 0..channels {
            let (lo, hi) = self.states.split_at_mut(MAX_CHANNELS);
            let st_low = &mut lo[c];
            let st_high = &mut hi[c];
            let ch_audio = &mut audio[c * MAX_FRAMES..c * MAX_FRAMES + frames];
            let mut low = self.low.current;
            let mut high = self.high.current;
            let ramp_frames = (self.low.remaining as usize).min(frames);
            for f in 0..ramp_frames {
                step_coefs(&mut low, &self.low_step);
                step_coefs(&mut high, &self.high_step);
                let x = ch_audio[f] as f64;
                let y = biquad_df1(x, &low, st_low);
                ch_audio[f] = biquad_df1(y, &high, st_high) as f32;
            }
            for f in ramp_frames..frames {
                let x = ch_audio[f] as f64;
                let y = biquad_df1(x, &low, st_low);
                ch_audio[f] = biquad_df1(y, &high, st_high) as f32;
            }
        }
        // The per-lane loops each replayed the same ramp; advance it once.
        let frac = frames;
        self.low.advance(frac);
        self.high.advance(frac);
    }
}

fn set_ramp_step(r: &mut Ramp, target: Coefs, step: &mut Coefs, frames: u32) {
    let d = frames as f64;
    step.b0 = (target.b0 - r.current.b0) / d;
    step.b1 = (target.b1 - r.current.b1) / d;
    step.b2 = (target.b2 - r.current.b2) / d;
    step.a1 = (target.a1 - r.current.a1) / d;
    step.a2 = (target.a2 - r.current.a2) / d;
    // For `advance`: a ramp goes on in the next block where this one ends.
    r.step = *step;
    r.target = target;
}

fn step_coefs(c: &mut Coefs, step: &Coefs) {
    c.b0 += step.b0;
    c.b1 += step.b1;
    c.b2 += step.b2;
    c.a1 += step.a1;
    c.a2 += step.a2;
}

/// Upstream TiltEQ shelf design (static helpers in tilt_eq/kernel.cpp).
fn design_shelf(cosine: f64, sine: f64, gain_db: f64, low: bool) -> Coefs {
    let a = 10.0f64.powf(gain_db / 40.0);
    let sqrt_a = a.sqrt();
    let alpha = sine * 0.5 * ((a + 1.0 / a) + 2.0).sqrt();
    let c1 = a + 1.0;
    let c2 = a - 1.0;
    let c3 = 2.0 * sqrt_a * alpha;
    let c4 = c2 * cosine;
    let c5 = c1 * cosine;
    let (b0, b1, b2, a0, a1, a2) = if low {
        (
            a * (c1 - c4 + c3),
            2.0 * a * (c2 - c5),
            a * (c1 - c4 - c3),
            c1 + c4 + c3,
            -2.0 * (c2 + c5),
            c1 + c4 - c3,
        )
    } else {
        (
            a * (c1 + c4 + c3),
            -2.0 * a * (c2 + c5),
            a * (c1 + c4 - c3),
            c1 - c4 + c3,
            2.0 * (c2 - c5),
            c1 - c4 - c3,
        )
    };
    let inv = 1.0 / a0;
    Coefs { b0: b0 * inv, b1: b1 * inv, b2: b2 * inv, a1: a1 * inv, a2: a2 * inv }
}

impl PeqOp {
    fn refresh(&mut self, ramp: bool, fs: f64) {
        let frames = transition_frames(fs);
        let mut changed = [false; PEQ_BANDS];
        let mut topology = [false; PEQ_BANDS];
        for band in 0..PEQ_BANDS {
            let o = 1 + band * 5;
            let freq = self.params[o] as f32;
            let gain = self.params[o + 1] as f32;
            let q = self.params[o + 2] as f32;
            let ty = self.params[o + 3] as f32;
            let en = self.params[o + 4] as f32;
            let b = &self.bands[band];
            topology[band] = ty != b.prev_type || en != b.prev_enabled;
            changed[band] = topology[band]
                || freq != b.prev_freq
                || gain != b.prev_gain
                || q != b.prev_q;
        }
        for band in 0..PEQ_BANDS {
            if !changed[band] {
                continue;
            }
            let o = 1 + band * 5;
            let designed = make_peq_coefficients(
                self.params[o + 1],
                self.params[o + 3],
                self.params[o],
                self.params[o + 2],
                self.params[o + 4],
                fs,
            )
            .unwrap_or_else(Coefs::identity);
            let b = &mut self.bands[band];
            if !ramp || topology[band] {
                b.ramp.snap(designed);
            } else {
                b.ramp.retarget(designed, frames);
            }
            b.prev_freq = self.params[o] as f32;
            b.prev_gain = self.params[o + 1] as f32;
            b.prev_q = self.params[o + 2] as f32;
            b.prev_type = self.params[o + 3] as f32;
            b.prev_enabled = self.params[o + 4] as f32;
        }
        let mg = self.params[0] as f32;
        if mg != self.prev_master {
            let target = 10.0f64.powf(self.params[0] / 20.0);
            if self.prev_master.is_nan() || !ramp {
                self.master.snap(target);
            } else {
                self.master.retarget(target, frames);
            }
            self.prev_master = mg;
        }
    }

    fn process(&mut self, audio: &mut [f32], channels: usize, frames: usize, _fs: f64) {
        // Channel pairs run in one frame loop (upstream processChannelLanes<2>)
        // so their independent recursions overlap and hide the DF1 latency.
        let mut c = 0usize;
        while c < channels {
            let pair = c + 1 < channels;
            for band in 0..PEQ_BANDS {
                if !self.bands[band].ramp.processing_required() {
                    continue;
                }
                let ramp = self.bands[band].ramp;
                let base = band * MAX_CHANNELS + c;
                let (s0, rest) = self.states[base..base + 2].split_at_mut(1);
                let sl = &mut s0[0];
                let sr = &mut rest[0];
                let (l, r) = audio[c * MAX_FRAMES..].split_at_mut(MAX_FRAMES);
                if pair {
                    filter_lanes(&mut l[..frames], Some(&mut r[..frames]), &ramp, sl, sr);
                } else {
                    filter_lanes(&mut l[..frames], None, &ramp, sl, sr);
                }
            }
            c += if pair { 2 } else { 1 };
        }
        for band in &mut self.bands {
            band.ramp.advance(frames);
        }
        let apply_master = self.master.remaining != 0 || self.master.current != 1.0;
        if apply_master {
            let mut c = 0usize;
            while c < channels {
                let pair = c + 1 < channels;
                let (l, r) = audio[c * MAX_FRAMES..].split_at_mut(MAX_FRAMES);
                if pair {
                    for f in 0..frames {
                        let g = self.master.value(f);
                        l[f] = (l[f] as f64 * g) as f32;
                        r[f] = (r[f] as f64 * g) as f32;
                    }
                } else {
                    for f in 0..frames {
                        let g = self.master.value(f);
                        l[f] = (l[f] as f64 * g) as f32;
                    }
                }
                c += if pair { 2 } else { 1 };
            }
        }
        self.master.advance_block(frames);
    }
}

impl CrossfeedOp {
    fn update_delay_ramp(&mut self) {
        let requested =
            (self.params[1] * self.sample_rate / 1000.0).floor().max(0.0);
        let size = self.delay_l.len() as f64;
        let delay = requested.min(size - 1.0);
        if !self.delay_initialized {
            self.delay.snap(delay);
            self.delay_initialized = true;
        } else {
            let frames = transition_frames(self.sample_rate);
            self.delay.retarget(delay, frames);
        }
    }

    fn read_delay(buffer: &[f32], write: usize, delay: f64) -> f64 {
        let size = buffer.len();
        let newer_delay = delay as usize;
        let fraction = delay - newer_delay as f64;
        let newer = if write >= newer_delay { write - newer_delay } else { write + size - newer_delay };
        let older = if newer == 0 { size - 1 } else { newer - 1 };
        let newer_sample = buffer[newer] as f64;
        newer_sample + (buffer[older] as f64 - newer_sample) * fraction
    }

    fn process(&mut self, audio: &mut [f32], frames: usize) {
        let level_gain = 10.0f64.powf(self.params[0] / 20.0);
        let lp_coef = (-2.0 * std::f64::consts::PI * self.params[2] / self.sample_rate).exp();
        let lp_input = 1.0 - lp_coef;
        let norm = 1.0 / (1.0 + level_gain * level_gain).sqrt();
        let size = self.delay_l.len();
        let (left, right) = audio.split_at_mut(MAX_FRAMES);
        for f in 0..frames {
            let li = left[f] as f64;
            let ri = right[f] as f64;
            self.delay_l[self.delay_pos] = left[f];
            self.delay_r[self.delay_pos] = right[f];
            let cur = self.delay.value(f);
            let dl = Self::read_delay(&self.delay_l, self.delay_pos, cur);
            let dr = Self::read_delay(&self.delay_r, self.delay_pos, cur);
            self.delay_pos = if self.delay_pos + 1 == size { 0 } else { self.delay_pos + 1 };
            self.lp_l = lp_input * dl + lp_coef * self.lp_l;
            self.lp_r = lp_input * dr + lp_coef * self.lp_r;
            left[f] = ((li + self.lp_r * level_gain) * norm) as f32;
            right[f] = ((ri + self.lp_l * level_gain) * norm) as f32;
        }
        self.delay.advance(frames);
    }
}

impl MatrixOp {
    fn process(&mut self, audio: &mut [f32], frames: usize, _fs: f64) {
        let mode = self.params[0];
        let swap = self.params[1] == 1.0;
        let (left, right) = audio.split_at_mut(MAX_FRAMES);
        for f in 0..frames {
            let mg = self.mid.advance();
            let sg = self.side.advance();
            let mut l = left[f] as f64;
            let mut r = right[f] as f64;
            if swap {
                std::mem::swap(&mut l, &mut r);
            }
            if mode == 0.0 {
                let mid = (l + r) * 0.5;
                let side = (l - r) * 0.5;
                left[f] = (mid * mg) as f32;
                right[f] = (side * sg) as f32;
            } else {
                let mo = l * mg;
                let so = r * sg;
                if swap {
                    left[f] = (mo - so) as f32;
                    right[f] = (mo + so) as f32;
                } else {
                    left[f] = (mo + so) as f32;
                    right[f] = (mo - so) as f32;
                }
            }
        }
    }
}

impl DelayOp {
    fn update_delay(&mut self, fs: f64, time_align: bool) {
        // Delay (ms) with a 5 ms ramp; pre-delay handled as a second tap in the
        // host program when needed.
        let samples = if time_align {
            self.params[0] * fs / 1000.0
        } else {
            self.params[0] * fs * 0.001
        }
        .clamp(0.0, (self.max_samples - 1) as f64);
        if !self.initialized {
            self.delay.snap(samples);
            self.initialized = true;
        } else {
            self.delay.retarget(samples, transition_frames(fs));
        }
    }

    fn process(&mut self, audio: &mut [f32], channels: usize, frames: usize, _fs: f64, _ta: bool) {
        let max = self.max_samples;
        for c in 0..channels {
            let ch = &mut audio[c * MAX_FRAMES..c * MAX_FRAMES + frames];
            for f in 0..frames {
                let input = ch[f];
                self.buffer[c * max + self.pos] = input;
                let d = self.delay.value(f);
                let lower = d as usize;
                let frac = d - lower as f64;
                let read = |back: usize| -> f64 {
                    let idx = if self.pos >= back { self.pos - back } else { self.pos + max - back };
                    self.buffer[c * max + idx] as f64
                };
                let out = if frac == 0.0 {
                    read(lower)
                } else {
                    read(lower) * (1.0 - frac) + read(lower + 1) * frac
                };
                ch[f] = out as f32;
            }
        }
        self.pos = (self.pos + frames) % max;
        self.delay.advance(frames);
    }
}

/// Writes `input` to a ring from `pos` on; of more than a turn, the end stays.
fn store_ring(ring: &mut [f32], pos: usize, input: &[f32]) {
    let skip = input.len().saturating_sub(ring.len());
    let at = (pos + skip) % ring.len();
    let (head, rest) = input[skip..].split_at((input.len() - skip).min(ring.len() - at));
    ring[at..at + head.len()].copy_from_slice(head);
    ring[..rest.len()].copy_from_slice(rest);
}

impl IrOp {
    fn process(&mut self, audio: &mut [f32], channels: usize, frames: usize) {
        let (left, right) = audio.split_at_mut(MAX_FRAMES);
        if channels != 2 {
            // Upstream applies dry-only when the routed channel count differs
            // from the processing channel count.
            for f in 0..frames {
                let dg = self.dry.advance();
                for c in 0..channels {
                    let i = c * MAX_FRAMES + f;
                    audio[i] = (audio[i] as f64 * dg) as f32;
                }
            }
            return;
        }
        let delay = self.pre_ramp.current;
        let zero_pre_delay = self.pre_ramp.remaining == 0 && delay == 0.0 && frames <= self.pre_len;
        if zero_pre_delay {
            // Keep pre_delay history updated in case patch_params starts a ramp later,
            // but pass left/right straight into the convolver (skipping wet_in copy).
            let (len, pos) = (self.pre_len, self.pre_pos);
            let head = frames.min(len - pos);
            for (c, input) in [&left[..frames], &right[..frames]].into_iter().enumerate() {
                let line = &mut self.pre_delay[c * len..(c + 1) * len];
                line[pos..pos + head].copy_from_slice(&input[..head]);
                if head < frames {
                    line[..frames - head].copy_from_slice(&input[head..]);
                }
            }
            self.pre_pos = if pos + frames >= len { pos + frames - len } else { pos + frames };
            let [wet_l, wet_r] = &mut self.wet_out;
            self.convolver.process_block(
                [&left[..frames], &right[..frames]],
                [&mut wet_l[..frames], &mut wet_r[..frames]],
            );
        } else {
            if self.pre_ramp.remaining == 0 && delay.fract() == 0.0 && delay as usize + frames <= self.pre_len {
                self.pre_delay_copy(left, right, frames, delay as usize);
            } else {
                self.pre_delay_block(left, right, frames);
            }
            let [in_l, in_r] = &self.wet_in;
            let [wet_l, wet_r] = &mut self.wet_out;
            self.convolver.process_block(
                [&in_l[..frames], &in_r[..frames]],
                [&mut wet_l[..frames], &mut wet_r[..frames]],
            );
        }
        let [wet_l, wet_r] = &self.wet_out;
        if self.wet.remaining == 0 && self.dry.remaining == 0 && self.dry.current == 0.0 {
            // The usual case: the BRIR alone, at a settled level.
            let gain = self.wet.current as f32;
            for (c, (out, wet)) in [(left, wet_l), (right, wet_r)].into_iter().enumerate() {
                if !self.in_step {
                    store_ring(&mut self.dry_delay[c * self.dry_len..][..self.dry_len], self.dry_pos, &out[..frames]);
                }
                scale_f32_slice(&mut out[..frames], &wet[..frames], gain);
            }
            if !self.in_step {
                self.dry_pos = (self.dry_pos + frames) % self.dry_len;
            }
            self.pre_ramp.advance(frames);
            return;
        }
        // Dry path delayed by the reported latency (dry_len = latency + 1). Its
        // line is always written, so the dry level can ramp up at any time.
        let mut read = if self.dry_pos + 1 == self.dry_len { 0 } else { self.dry_pos + 1 };
        let (dry_l, dry_r) = self.dry_delay.split_at_mut(self.dry_len);
        for f in 0..frames {
            // Read before write: with latency 0 both are the same cell, and the
            // dry path is then one frame late (kept as is).
            let (dl, dr) = if self.in_step { (left[f], right[f]) } else { (dry_l[read], dry_r[read]) };
            dry_l[self.dry_pos] = left[f];
            dry_r[self.dry_pos] = right[f];
            self.dry_pos = read;
            read = if read + 1 == self.dry_len { 0 } else { read + 1 };
            let wg = self.wet.advance();
            let dg = self.dry.advance();
            left[f] = (wet_l[f] as f64 * wg + dl as f64 * dg) as f32;
            right[f] = (wet_r[f] as f64 * wg + dr as f64 * dg) as f32;
        }
        self.pre_ramp.advance(frames);
    }

    /// `pre_delay_block` for a settled delay of whole samples: plain copies.
    fn pre_delay_copy(&mut self, left: &[f32], right: &[f32], frames: usize, delay: usize) {
        let (len, pos) = (self.pre_len, self.pre_pos);
        let from = if pos >= delay { pos - delay } else { pos + len - delay };
        for (c, input) in [left, right].into_iter().enumerate() {
            let line = &mut self.pre_delay[c * len..(c + 1) * len];
            let head = frames.min(len - pos);
            line[pos..pos + head].copy_from_slice(&input[..head]);
            line[..frames - head].copy_from_slice(&input[head..frames]);
            let out = &mut self.wet_in[c][..frames];
            let head = frames.min(len - from);
            out[..head].copy_from_slice(&line[from..from + head]);
            out[head..].copy_from_slice(&line[..frames - head]);
        }
        self.pre_pos = if pos + frames >= len { pos + frames - len } else { pos + frames };
    }

    /// The wet input through its delay line (linear interpolated read). Writes
    /// each frame first, so a 0 ms pre-delay is an exact passthrough.
    fn pre_delay_block(&mut self, left: &[f32], right: &[f32], frames: usize) {
        for f in 0..frames {
            self.pre_delay[self.pre_pos] = left[f];
            self.pre_delay[self.pre_len + self.pre_pos] = right[f];
            let pd = self.pre_ramp.value(f);
            let whole = pd as usize;
            let frac = pd - whole as f64;
            let at = |back: usize| {
                let i = self.pre_pos + self.pre_len - back;
                if i >= self.pre_len { i - self.pre_len } else { i }
            };
            for c in 0..2 {
                let line = &self.pre_delay[c * self.pre_len..(c + 1) * self.pre_len];
                let v = if frac == 0.0 {
                    line[at(whole)] as f64
                } else {
                    line[at(whole)] as f64 * (1.0 - frac) + line[at(whole + 1)] as f64 * frac
                };
                self.wet_in[c][f] = v as f32;
            }
            self.pre_pos = if self.pre_pos + 1 == self.pre_len { 0 } else { self.pre_pos + 1 };
        }
    }
}

#[cfg(test)]
mod alloc_guard_tests {
    use super::*;

    /// `process` and `patch_params` must not allocate: they run on the
    /// AudioWorklet render thread, where a heap allocation risks a
    /// growth stall / priority inversion. The whole chain (volume, PEQ,
    /// tilt, crossfeed, IR convolver with a 512-frame IR) is warmed up
    /// first so lazy one-time setup is excluded, then guarded.
    // The engine tests below share the global ENGINE static; serialize them.
    static ENGINE_TEST_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

    #[test]
    fn process_and_patch_do_not_allocate() {
        let _guard = ENGINE_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let doc = br#"{"version":1,"chain":[
            {"id":"v","type":"Volume","channel":"all","parameters":{"volume":-3}},
            {"id":"p","type":"FifteenBandPEQ","channel":"all","parameters":{"masterGain":1,
             "frequencies":[1000],"gains":[3],"qValues":[1.4],"enabledBands":[true],"filterTypes":["peaking"]}},
            {"id":"t","type":"TiltEQ","channel":"all","parameters":{"pivotFrequency":1000,"slope":2}},
            {"id":"x","type":"CrossfeedFilter","channel":"all","parameters":{"level":-12,"delay":0.3,"lowPassFrequency":700}},
            {"id":"i","type":"IRReverb","channel":"all","parameters":{"wetLevel":-15,"dryLevel":0}}
        ]}"#;
        let compiled = compiler::compile_program(doc, 48000.0, 2, 512, -1).unwrap();
        let ir_ptr = ir_reserve(2 * 512);
        assert!(!ir_ptr.is_null());
        let ir = unsafe { core::slice::from_raw_parts_mut(ir_ptr, 2 * 512) };
        for v in ir.iter_mut() { *v = 0.0; }
        ir[0] = 1.0;
        ir[7] = 0.3;
        ir[512] = 0.8;
        ir[512 + 300] = 0.2;
        let prog = unsafe { &mut *core::ptr::addr_of_mut!(PROGRAM) };
        prog[..compiled.bytes.len()].copy_from_slice(&compiled.bytes);
        assert_eq!(load_program(compiled.bytes.len() as u32), 0);
        assert_eq!(op_count(), 5);

        let mut inp = [0.0f32; MAX_CHANNELS * MAX_FRAMES];
        let mut out = [0.0f32; MAX_CHANNELS * MAX_FRAMES];
        for i in 0..MAX_FRAMES {
            inp[i] = ((i as f32) * 0.01).sin();
            inp[MAX_FRAMES + i] = ((i as f32) * 0.013).cos() * 0.5;
        }
        // Warm (lazy plans/ramps settle), then guard.
        unsafe { process(inp.as_ptr(), out.as_mut_ptr(), MAX_FRAMES as u32) };
        let vol = [-6.0f64];
        assert_eq!(patch_params(0, 0, vol.as_ptr(), 1), 0);
        unsafe { process(inp.as_ptr(), out.as_mut_ptr(), MAX_FRAMES as u32) };

        alloc_counter::start();
        for _ in 0..64 {
            unsafe { process(inp.as_ptr(), out.as_mut_ptr(), MAX_FRAMES as u32) };
        }
        let mg = [2.0f64];
        assert_eq!(patch_params(1, 0, mg.as_ptr(), 1), 0);
        let slope = [3.0f64];
        assert_eq!(patch_params(2, 1, slope.as_ptr(), 1), 0);
        let xf = [-9.0f64];
        assert_eq!(patch_params(3, 0, xf.as_ptr(), 1), 0);
        let n = alloc_counter::stop();
        assert_eq!(n, 0, "process/patch_params allocated {n} time(s)");
    }

    /// Engine silence bypass: after a long all-zero run (past every tail
    /// span, so the bypass engages), output must be exactly zero, and a
    /// repeated impulse must reproduce the first impulse's response —
    /// frozen/flushed state must not shift or resurrect tail samples.
    #[test]
    fn silence_bypass_preserves_tail_and_resume() {
        let _guard = ENGINE_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let doc = br#"{"version":1,"chain":[
            {"id":"v","type":"Volume","channel":"all","parameters":{"volume":-3}},
            {"id":"p","type":"FifteenBandPEQ","channel":"all","parameters":{"masterGain":1,
             "frequencies":[1000],"gains":[3],"qValues":[1.4],"enabledBands":[true],"filterTypes":["peaking"]}},
            {"id":"t","type":"TiltEQ","channel":"all","parameters":{"pivotFrequency":1000,"slope":2}},
            {"id":"x","type":"CrossfeedFilter","channel":"all","parameters":{"level":-12,"delay":0.3,"lowPassFrequency":700}},
            {"id":"i","type":"IRReverb","channel":"all","parameters":{"wetLevel":-15,"dryLevel":0}}
        ]}"#;
        let compiled = compiler::compile_program(doc, 48000.0, 2, 512, -1).unwrap();
        let ir_ptr = ir_reserve(2 * 512);
        assert!(!ir_ptr.is_null());
        let ir = unsafe { core::slice::from_raw_parts_mut(ir_ptr, 2 * 512) };
        for v in ir.iter_mut() { *v = 0.0; }
        ir[0] = 1.0;
        ir[7] = 0.3;
        ir[512] = 0.8;
        ir[512 + 300] = 0.2;
        let prog = unsafe { &mut *core::ptr::addr_of_mut!(PROGRAM) };
        prog[..compiled.bytes.len()].copy_from_slice(&compiled.bytes);
        assert_eq!(load_program(compiled.bytes.len() as u32), 0);

        let frames = 128u32;
        let mut impulse = [0.0f32; MAX_CHANNELS * MAX_FRAMES];
        let mut zero = [0.0f32; MAX_CHANNELS * MAX_FRAMES];
        impulse[0] = 1.0;
        impulse[MAX_FRAMES] = 0.7;
        let run = |input: &[f32; MAX_CHANNELS * MAX_FRAMES], blocks: usize| -> Vec<[f32; MAX_CHANNELS * MAX_FRAMES]> {
            let mut out = [0.0f32; MAX_CHANNELS * MAX_FRAMES];
            let mut captured = Vec::with_capacity(blocks);
            for _ in 0..blocks {
                unsafe { process(input.as_ptr(), out.as_mut_ptr(), frames) };
                captured.push(out);
            }
            captured
        };
        // Warm up lazy state, let it decay, then capture the reference
        // impulse response from a settled (zero) state.
        let _ = run(&impulse, 4);
        let _ = run(&zero, 400);
        let first = run(&impulse, 16);
        // Long silence: output must reach exact zero and stay there.
        let silence = run(&zero, 400);
        assert!(
            silence[200..].iter().all(|b| b.iter().all(|&v| v == 0.0)),
            "silent-run output did not reach exact zero"
        );
        // Second impulse after the bypassed silence: same response.
        let second = run(&impulse, 16);
        for (a, b) in first.iter().zip(second.iter()) {
            for (x, y) in a.iter().zip(b.iter()) {
                assert!((x - y).abs() < 1e-5, "resume response diverged: {x} vs {y}");
            }
        }
    }

    /// In step with the host the output is the same, without the latency.
    #[test]
    fn in_step_is_the_same_sound_earlier() {
        let _guard = ENGINE_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let doc = br#"{"version":1,"chain":[
            {"id":"i","type":"IRReverb","channel":"all","parameters":{"wetLevel":-3,"dryLevel":-6,"dryEnabled":true,"latency":1024}}
        ]}"#;
        const IR: usize = 26424;
        let mut seed = 1u32;
        let mut noise = move || {
            seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
            (seed >> 8) as f32 / 8388608.0 - 1.0
        };
        let ir: Vec<f32> = (0..4 * IR).map(|i| noise() * (-((i % IR) as f32) / 5000.0).exp() * 0.1).collect();
        let input: Vec<f32> = (0..2 * 65536).map(|_| noise() * 0.5).collect();
        let mut run = |host: usize, frames: usize| {
            let compiled = compiler::compile_program(doc, 48000.0, 4, IR as i64 as _, -1).unwrap();
            let ptr = ir_reserve(4 * IR as u32);
            unsafe { core::slice::from_raw_parts_mut(ptr, 4 * IR) }.copy_from_slice(&ir);
            let prog = unsafe { &mut *core::ptr::addr_of_mut!(PROGRAM) };
            prog[..compiled.bytes.len()].copy_from_slice(&compiled.bytes);
            set_host_block(host as u32);
            assert_eq!(load_program(compiled.bytes.len() as u32), 0);
            set_host_block(0);
            let (mut inp, mut out) = ([0.0f32; MAX_CHANNELS * MAX_FRAMES], [0.0f32; MAX_CHANNELS * MAX_FRAMES]);
            let mut all = vec![];
            for at in (0..65536).step_by(frames) {
                for c in 0..2 {
                    inp[c * MAX_FRAMES..][..frames].copy_from_slice(&input[c * 65536 + at..][..frames]);
                }
                unsafe { process(inp.as_ptr(), out.as_mut_ptr(), frames as u32) };
                all.extend((0..frames).map(|f| (out[f], out[MAX_FRAMES + f])));
            }
            (latency_samples() as usize, all)
        };
        let (late, reference) = run(0, 128);
        assert_eq!(late, 1024);
        for host in [256, 512, 1024, 2048] {
            let (latency, out) = run(host, host);
            assert_eq!(latency, 0);
            let (mut error, mut power) = (0.0f64, 0.0f64);
            for (a, b) in reference[late..].iter().zip(&out) {
                error += ((a.0 - b.0) as f64).powi(2) + ((a.1 - b.1) as f64).powi(2);
                power += (a.0 as f64).powi(2) + (a.1 as f64).powi(2);
            }
            let db = 10.0 * (error / power).log10();
            assert!(db < -120.0, "host block {host}: {db:.1} dB");
        }
        assert_eq!(timing(1024, 128), Timing::Latency(1024));
        assert_eq!(timing(0, 128), Timing::InStep(128));
        assert_eq!(timing(1024, 480), Timing::Latency(1024));
    }
}
