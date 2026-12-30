//! Virtual-surround upmix + binaural fold core (WASM, ABI 5).
//!
//! Chain per 128-frame quantum: up to 8 input slots -> 8x8 routing matrix
//! (upstream ASH/E-APO modes: stereo upmix A/B, true 5.1/7.1 with C+SUB,
//! 7.1 downmix; see js/briq-surround.js computeUpmix71Routing) -> per-speaker dezippered
//! gains + ring-buffer delays -> partitioned overlap-save convolution
//! over real FFTs (rustfft/realfft) -> per-ear spectral sum (one inverse
//! FFT per ear per stage) -> dezippered preamp. Engine variants: the
//! PART=128 builds use a multi-resolution ladder with zero added latency;
//! the PART=512 efficient build uses uniform partitions (+512 latency).
//! Supports room BRIRs up to 65536 taps/path. Exact profile
//! (PARAM_EXACT=1): gains/preamp snap at block rate, no dither (upstream
//! E-APO semantics). Enhanced: 10 ms dezipper + 1e-18 dither.
//!
//! Memory: host-visible statics are only PARAMS (128 f32) and the staging
//! block (10 x 1024 f32). IR staging is an exact-size Vec reserved via
//! `ir_reserve`; spectra/history are exact-sized at load (see
//! convolver.rs). No allocation happens in `process`.

#[macro_use]
#[path = "../../briq/src/multiply.rs"]
mod multiply;
mod convolver;
pub mod fold;
pub mod layouts;
pub mod params;

// talc dynamic WASM allocator (replaces dlmalloc in the shipped build;
// host tests keep the system allocator via the cfg).
#[cfg(all(feature = "ffi", not(target_feature = "atomics"), target_family = "wasm"))]
#[global_allocator]
static TALC: talc::wasm::WasmDynamicTalc = talc::wasm::new_wasm_dynamic_allocator();

use convolver::{Convolver, DelayFrac, SPK};

// Test-only counting allocator guard: proves `process` performs zero heap
// allocations. Counting is thread-local, so parallel tests cannot pollute
// a guard window; the wrapper is cfg(test)-only and never ships in WASM.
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

const SLOTS: usize = 8;
const MAXTAPS: usize = 65536;
const MAXF: usize = 1024;
const PARAM_WORDS: usize = 128;
/// Frontend quantum: routing/gain-ramp chunk fed to the convolver.
const Q: usize = 128;
/// Preamp ring depth (power of two; drain lag is at most the 512 latency).
const PRE_RING: usize = 4096;
const DEFAULT_HIST_RING: usize = 4096;

const PARAM_COEF: usize = 0; // 64: [spk][slot] routing matrix
const PARAM_GAIN: usize = 64; // 8: linear target gains (mute = 0)
const PARAM_DELAY: usize = 72; // 8: integer delay samples (truncated in core)
const PARAM_PREAMP: usize = 80; // 1: linear target
const PARAM_EXACT: usize = 81; // 1: 1 = snap gains + no dither (E-APO exact)
const PARAM_TAPS: usize = 82; // 1: active IR tap count (1..=MAXTAPS)
const PARAM_FRAC: usize = 83; // 8: fractional delay 0..1 per speaker (linear interp)
const PARAM_LFE: usize = 91; // 5: RBJ LP b0 b1 b2 a1 a2 for speaker 3 (Enhanced LFE row)

static mut PARAMS: [f32; PARAM_WORDS] = [0.0; PARAM_WORDS];
static mut STAGING: [f32; 10 * MAXF] = [0.0; 10 * MAXF];
static mut IR_STAGING: Vec<f32> = Vec::new();
/// Staged binaural IR set for the non-realtime peak estimator (16 * taps f32).
static mut PEAK_IR: Vec<f32> = Vec::new();

fn read_params() -> [f32; PARAM_WORDS] {
    unsafe { core::ptr::addr_of!(PARAMS).read() }
}

#[derive(Clone, Copy)]
struct RouteEntry {
    slot: u8,
    coef: f32,
}

struct Engine {
    conv: Convolver,
    dezip: f32,
    /// [speaker][hist_ring] post-routing signal history (delay reads).
    hist: Vec<f32>,
    hist_ring: usize,
    /// [take] scratch for one speaker's routed signal.
    sigbuf: Vec<f32>,
    /// [speaker][Q] per-sample gain ramp for the current chunk.
    gain_ramp: Vec<f32>,
    /// [PRE_RING] preamp value per absolute sample position, by abs index.
    prestash: Vec<f32>,
    /// Drain scratch (raw ring samples before preamp/dither).
    tmp_l: Vec<f32>,
    tmp_r: Vec<f32>,
    cur_gain: [f32; SPK],
    cur_preamp: f32,
    abs_in: u64, // total samples fed into hist
    /// Consecutive most-recent routed (post-routing, post-gain) samples
    /// written to hist that are all zero across speakers. Drives the
    /// convolver silence fast path (see process()).
    routed_silent: u64,
    lcg: u32,
    lp_x1: f32,
    lp_x2: f32,
    lp_y1: f32,
    lp_y2: f32,
    // Sparse routing plan: nonzero (slot, coef) entries per speaker row.
    route_off: [usize; SPK + 1],
    route_entries: Vec<RouteEntry>,
    param_snapshot: [f32; PARAM_WORDS],
}

static mut ENGINE: Option<Engine> = None;

fn engine() -> Option<&'static mut Engine> {
    unsafe { (*core::ptr::addr_of_mut!(ENGINE)).as_mut() }
}

impl Engine {
    fn new(sample_rate: f32) -> Engine {
        let sr = if sample_rate > 0.0 { sample_rate } else { 48000.0 };
        let x = -1.0 / (0.010 * sr);
        let dezip = 1.0 - (1.0 + x * (1.0 + x * (0.5 + x * (1.0 / 6.0 + x * (1.0 / 24.0)))));
        Engine {
            conv: Convolver::new(),
            dezip,
            hist: vec![0.0; SPK * DEFAULT_HIST_RING],
            hist_ring: DEFAULT_HIST_RING,
            sigbuf: vec![0.0; Q],
            gain_ramp: vec![0.0; SPK * Q],
            prestash: vec![0.0; PRE_RING],
            tmp_l: vec![0.0; MAXF],
            tmp_r: vec![0.0; MAXF],
            cur_gain: [0.0; SPK],
            cur_preamp: 0.0,
            abs_in: 0,
            routed_silent: 0,
            lcg: 0x1234_5678,
            lp_x1: 0.0,
            lp_x2: 0.0,
            lp_y1: 0.0,
            lp_y2: 0.0,
            route_off: [0; SPK + 1],
            // Pre-reserved to the dense-matrix maximum (SPK x SLOTS) so
            // ensure_plan's rebuild on a param change never allocates on
            // the audio thread.
            route_entries: Vec::with_capacity(SPK * SLOTS),
            param_snapshot: [f32::NAN; PARAM_WORDS],
        }
    }

    fn ensure_plan(&mut self) {
        let p = read_params();
        if p == self.param_snapshot {
            return;
        }
        self.param_snapshot = p;
        self.route_entries.clear();
        for s in 0..SPK {
            self.route_off[s] = self.route_entries.len();
            for c in 0..SLOTS {
                let coef = p[PARAM_COEF + s * SLOTS + c];
                if coef != 0.0 {
                    self.route_entries.push(RouteEntry { slot: c as u8, coef });
                }
            }
        }
        self.route_off[SPK] = self.route_entries.len();
    }

    fn reset(&mut self) {
        for v in self.hist.iter_mut() {
            *v = 0.0;
        }
        for v in self.prestash.iter_mut() {
            *v = 0.0;
        }
        self.conv.reset_streams();
        // Snap-init: gains/preamp start AT target (upstream config-load
        // semantics; load_ir runs reset after params are uploaded).
        let p = read_params();
        for s in 0..SPK {
            self.cur_gain[s] = p[PARAM_GAIN + s];
        }
        self.cur_preamp = p[PARAM_PREAMP];
        self.abs_in = 0;
        self.routed_silent = 0;
        self.lp_x1 = 0.0;
        self.lp_x2 = 0.0;
        self.lp_y1 = 0.0;
        self.lp_y2 = 0.0;
        self.lcg = 0x1234_5678;
        self.ensure_plan();
    }

    #[inline]
    fn dither(&mut self, exact: bool) -> f32 {
        if exact {
            return 0.0;
        }
        self.lcg = self.lcg.wrapping_mul(1664525).wrapping_add(1013904223);
        ((self.lcg >> 8) & 0x00FF_FFFF) as f32 * (1.0 / 16777216.0) * 2.0e-18 - 1.0e-18
    }

    /// Feed `take` (<= Q, chunk-local) samples starting at staging offset
    /// `off` into speaker histories: slots -> sparse routing ->
    /// (speaker 3: LFE lowpass) -> gain ramp -> ring. Advances abs_in.
    unsafe fn process_partial(&mut self, p: &[f32; PARAM_WORDS], in_ptr: *const f32, off: usize, take: usize) {
        let exact = p[PARAM_EXACT] > 0.5;
        let dz = self.dezip;
        let abs0 = self.abs_in as usize;
        let hmask = self.hist_ring - 1;
        let settled = exact
            || (self.cur_preamp == p[PARAM_PREAMP]
                && (0..SPK).all(|s| self.cur_gain[s] == p[PARAM_GAIN + s]));
        // Gain trajectories (same per-sample recurrence/order as the old
        // scalar core; values stored so the routing multiplies below can
        // run as flat loops).
        if settled {
            self.cur_preamp = p[PARAM_PREAMP];
            for s in 0..SPK {
                self.cur_gain[s] = p[PARAM_GAIN + s];
            }
            let ppos = abs0 & (PRE_RING - 1);
            let pfirst = take.min(PRE_RING - ppos);
            self.prestash[ppos..ppos + pfirst].fill(self.cur_preamp);
            if pfirst < take {
                self.prestash[..take - pfirst].fill(self.cur_preamp);
            }
        } else {
            for i in 0..take {
                self.cur_preamp += dz * (p[PARAM_PREAMP] - self.cur_preamp);
                self.prestash[(abs0 + i) & (PRE_RING - 1)] = self.cur_preamp;
                for s in 0..SPK {
                    self.cur_gain[s] += dz * (p[PARAM_GAIN + s] - self.cur_gain[s]);
                    self.gain_ramp[s * Q + i] = self.cur_gain[s];
                }
            }
        }
        let (lb0, lb1, lb2, la1, la2) = (
            p[PARAM_LFE],
            p[PARAM_LFE + 1],
            p[PARAM_LFE + 2],
            p[PARAM_LFE + 3],
            p[PARAM_LFE + 4],
        );
        let hpos = abs0 & hmask;
        let hfirst = take.min(self.hist_ring - hpos);
        for s in 0..SPK {
            // Copy this row's sparse entries out (small) to free the
            // borrow on self.route_entries while sigbuf is written.
            let mut ent = [RouteEntry { slot: 0, coef: 0.0 }; SLOTS];
            let mut n_ent = 0usize;
            for e in &self.route_entries[self.route_off[s]..self.route_off[s + 1]] {
                ent[n_ent] = *e;
                n_ent += 1;
            }
            for v in self.sigbuf[..take].iter_mut() {
                *v = 0.0;
            }
            for e in ent[..n_ent].iter() {
                let coef = e.coef;
                let slot_base = e.slot as usize * MAXF + off;
                // Vectorize across samples (each output sample keeps its
                // own mul+add, so results are bit-identical to scalar;
                // no FMA contraction without relaxed-simd). The slot
                // stride (MAXF) keeps each row's samples contiguous.
                #[cfg(all(target_arch = "wasm32", target_feature = "simd128"))]
                unsafe {
                    use core::arch::wasm32::*;
                    let sp = self.sigbuf.as_mut_ptr();
                    let cv = f32x4_splat(coef);
                    let mut i = 0usize;
                    while i + 4 <= take {
                        let xv = v128_load(in_ptr.add(slot_base + i) as *const v128);
                        let sv = v128_load(sp.add(i) as *const v128);
                        v128_store(sp.add(i) as *mut v128, f32x4_add(sv, f32x4_mul(cv, xv)));
                        i += 4;
                    }
                    while i < take {
                        *sp.add(i) += coef * *in_ptr.add(slot_base + i);
                        i += 1;
                    }
                }
                #[cfg(not(all(target_arch = "wasm32", target_feature = "simd128")))]
                for i in 0..take {
                    self.sigbuf[i] += coef * *in_ptr.add(slot_base + i);
                }
            }
            if s == 3 {
                // Enhanced LFE row: 120 Hz lowpass on the summed row
                // signal (gain applied after, matching the mirror IIR
                // position). Runs even for an all-zero row: state decay
                // is part of the documented semantics.
                for i in 0..take {
                    let sig = self.sigbuf[i];
                    let lp = lb0 * sig + lb1 * self.lp_x1 + lb2 * self.lp_x2
                        - la1 * self.lp_y1 - la2 * self.lp_y2;
                    self.lp_x2 = self.lp_x1;
                    self.lp_x1 = sig;
                    self.lp_y2 = self.lp_y1;
                    self.lp_y1 = lp;
                    self.sigbuf[i] = lp;
                }
            }
            let base = s * self.hist_ring;
            if settled {
                let g = self.cur_gain[s];
                write_scaled(
                    &mut self.hist[base + hpos..base + hpos + hfirst],
                    &self.sigbuf[..hfirst],
                    g,
                );
                if hfirst < take {
                    write_scaled(
                        &mut self.hist[base..base + (take - hfirst)],
                        &self.sigbuf[hfirst..take],
                        g,
                    );
                }
            } else {
                for i in 0..take {
                    let idx = (abs0 + i) & hmask;
                    self.hist[base + idx] = self.sigbuf[i] * self.gain_ramp[s * Q + i];
                }
            }
        }
        // Routed-silence tracking over the samples just written (post
        // routing/gain/LFE, i.e. exactly what the convolver gathers).
        let mut chunk_zero = true;
        for s in 0..SPK {
            let base = s * self.hist_ring;
            if !slice_all_zero(&self.hist[base + hpos..base + hpos + hfirst])
                || (hfirst < take && !slice_all_zero(&self.hist[base..base + (take - hfirst)]))
            {
                chunk_zero = false;
                break;
            }
        }
        if chunk_zero {
            self.routed_silent = self.routed_silent.saturating_add(take as u64);
        } else {
            self.routed_silent = 0;
        }
        self.abs_in += take as u64;
    }
}

#[inline]
fn write_scaled(dst: &mut [f32], src: &[f32], g: f32) {
    if g == 0.0 {
        dst.fill(0.0);
        return;
    }
    let n = dst.len();
    #[cfg(all(target_arch = "wasm32", target_feature = "simd128"))]
    unsafe {
        use core::arch::wasm32::*;
        let gv = f32x4_splat(g);
        let dp = dst.as_mut_ptr();
        let sp = src.as_ptr();
        let mut i = 0usize;
        while i + 4 <= n {
            v128_store(dp.add(i) as *mut v128, f32x4_mul(v128_load(sp.add(i) as *const v128), gv));
            i += 4;
        }
        while i < n {
            *dp.add(i) = *sp.add(i) * g;
            i += 1;
        }
        return;
    }
    #[cfg(not(all(target_arch = "wasm32", target_feature = "simd128")))]
    for (d, &s) in dst.iter_mut().zip(&src[..n]) {
        *d = s * g;
    }
}

#[inline]
fn slice_all_zero(a: &[f32]) -> bool {
    #[cfg(all(target_arch = "wasm32", target_feature = "simd128"))]
    unsafe {
        use core::arch::wasm32::*;
        let zero = f32x4_splat(0.0);
        let p = a.as_ptr();
        let n = a.len();
        let mut i = 0usize;
        while i + 8 <= n {
            let v0 = v128_load(p.add(i) as *const v128);
            let v1 = v128_load(p.add(i + 4) as *const v128);
            if v128_any_true(v128_or(f32x4_ne(v0, zero), f32x4_ne(v1, zero))) {
                return false;
            }
            i += 8;
        }
        while i + 4 <= n {
            let v = v128_load(p.add(i) as *const v128);
            if v128_any_true(f32x4_ne(v, zero)) {
                return false;
            }
            i += 4;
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

fn ensure_engine() -> &'static mut Engine {
    let e = engine();
    match e {
        Some(e) => e,
        None => {
            unsafe { *core::ptr::addr_of_mut!(ENGINE) = Some(Engine::new(48000.0)); }
            engine().expect("engine just installed")
        }
    }
}

#[cfg_attr(feature = "ffi", no_mangle)]
pub extern "C" fn abi_version() -> u32 {
    5
}

#[cfg_attr(feature = "ffi", no_mangle)]
pub extern "C" fn fft_n() -> i32 {
    convolver::FFTN as i32
}

#[cfg_attr(feature = "ffi", no_mangle)]
pub extern "C" fn partition_size() -> i32 {
    convolver::PART as i32
}

#[cfg_attr(feature = "ffi", no_mangle)]
pub extern "C" fn latency_samples() -> i32 {
    convolver::LATENCY as i32
}

#[cfg_attr(feature = "ffi", no_mangle)]
pub extern "C" fn params_ptr() -> *mut f32 {
    core::ptr::addr_of_mut!(PARAMS) as *mut f32
}

#[cfg_attr(feature = "ffi", no_mangle)]
pub extern "C" fn staging_ptr() -> *mut f32 {
    core::ptr::addr_of_mut!(STAGING) as *mut f32
}

#[cfg_attr(feature = "ffi", no_mangle)]
pub extern "C" fn max_frames() -> i32 {
    MAXF as i32
}

#[cfg_attr(feature = "ffi", no_mangle)]
pub extern "C" fn max_taps() -> i32 {
    MAXTAPS as i32
}

/// Reserves exact-size IR staging (`samples` f32, channel-major
/// [path][taps]) and returns its pointer (null on OOM). The host writes
/// the IR there, then calls setParams + load_ir. Staging is retained
/// (exact-size) for load_ir re-runs and replaced on the next reserve.
#[cfg_attr(feature = "ffi", no_mangle)]
pub extern "C" fn ir_reserve(samples: u32) -> *mut f32 {
    let mut v: Vec<f32> = Vec::new();
    if v.try_reserve_exact(samples as usize).is_err() {
        return core::ptr::null_mut();
    }
    v.resize(samples as usize, 0.0);
    let ptr = v.as_mut_ptr();
    unsafe {
        *core::ptr::addr_of_mut!(IR_STAGING) = v;
    }
    ptr
}

#[cfg_attr(feature = "ffi", no_mangle)]
pub extern "C" fn init(sample_rate: f32) {
    let sr = if sample_rate > 0.0 { sample_rate } else { 48000.0 };
    unsafe {
        *core::ptr::addr_of_mut!(ENGINE) = Some(Engine::new(sr));
    }
    if let Some(e) = engine() {
        e.reset();
    }
}

#[cfg_attr(feature = "ffi", no_mangle)]
pub extern "C" fn reset() {
    ensure_engine().reset();
}

/// Build convolution spectra from IR_STAGING, size the history ring,
/// then reset streaming state. Caller uploads staging (ir_reserve),
/// then PARAMS (taps word must be set), then load_ir.
#[cfg_attr(feature = "ffi", no_mangle)]
pub extern "C" fn load_ir() {
    let taps = (read_params()[PARAM_TAPS] as i32).clamp(1, MAXTAPS as i32) as usize;
    let e = ensure_engine();
    {
        // Staging is retained (exact-size, replaced on next ir_reserve) so
        // load_ir can be re-run after param changes, as with the old core.
        let ir: &Vec<f32> = unsafe { &*core::ptr::addr_of!(IR_STAGING) };
        e.conv.load(ir, taps);
    }
    let ring = e.conv.required_hist_ring();
    if ring != e.hist_ring {
        e.hist = vec![0.0; SPK * ring];
        e.hist_ring = ring;
    }
    e.reset();
}

/// Process one quantum. in_base points at staging slot 0 (8 input slots of
/// MAXF words each follow); out_l/out_r point at staging output slots 8/9.
/// The worklet always calls with frames == 128.
#[cfg_attr(feature = "ffi", no_mangle)]
pub extern "C" fn process(in_base: usize, out_l: usize, out_r: usize, frames: i32) {
    let n = frames.clamp(0, MAXF as i32) as usize;
    if n == 0 {
        return;
    }
    let outp_l = unsafe { core::slice::from_raw_parts_mut(out_l as *mut f32, n) };
    let outp_r = unsafe { core::slice::from_raw_parts_mut(out_r as *mut f32, n) };
    for v in outp_l.iter_mut() {
        *v = 0.0;
    }
    for v in outp_r.iter_mut() {
        *v = 0.0;
    }
    let Some(e) = engine() else { return };
    e.ensure_plan();
    let p = read_params();
    let in_ptr = in_base as *const f32;
    let mut done = 0usize;
    while done < n {
        let in_block = (e.abs_in % Q as u64) as usize;
        let take = (Q - in_block).min(n - done);
        unsafe { e.process_partial(&p, in_ptr, done, take) };
        done += take;
        // Per-speaker delay/frac + activity snapshot for this chunk.
        let mut delay_frac: DelayFrac = [(0, 0.0); SPK];
        let mut active = [false; SPK];
        let mut max_delay: u64 = 0;
        for s in 0..SPK {
            let dv = p[PARAM_DELAY + s];
            let delay = if dv <= 0.0 { 0i32 } else { dv as i32 };
            let frac = p[PARAM_FRAC + s].clamp(0.0, 1.0);
            delay_frac[s] = (delay, frac);
            if delay as u64 > max_delay {
                max_delay = delay as u64;
            }
            let row_nonzero = e.route_off[s + 1] > e.route_off[s];
            active[s] = row_nonzero && !(e.cur_gain[s] == 0.0 && p[PARAM_GAIN + s] == 0.0);
        }
        // Delayed-signal silence run: frac interpolation reads one extra
        // older routed sample, hence the +1 (conservative for frac == 0).
        let delayed_silence = e.routed_silent.saturating_sub(max_delay + 1);
        let hist_ring = e.hist_ring;
        let abs_end = e.abs_in;
        let hist = &e.hist;
        e.conv.on_chunk(hist, hist_ring, abs_end, &delay_frac, &active, delayed_silence);
    }
    // Drain assembled samples, applying per-sample preamp + dither
    // (ear-major order, matching the old core's dither sequence).
    let exact = p[PARAM_EXACT] > 0.5;
    let (count, start) = {
        let conv = &mut e.conv;
        let tmp_l = &mut e.tmp_l;
        let tmp_r = &mut e.tmp_r;
        conv.drain_raw(tmp_l, tmp_r, n, e.abs_in)
    };
    for i in 0..count {
        let pre = e.prestash[((start as usize) + i) & (PRE_RING - 1)];
        let raw = e.tmp_l[i];
        let dv = e.dither(exact);
        outp_l[i] = raw * pre + dv;
    }
    for i in 0..count {
        let pre = e.prestash[((start as usize) + i) & (PRE_RING - 1)];
        let raw = e.tmp_r[i];
        let dv = e.dither(exact);
        outp_r[i] = raw * pre + dv;
    }
}

// ---------------------------------------------------------------------------
// Routing (js/briq-surround.js computeUpmix71Routing / upmix71SpeakerGainLin).
// Additive exports under ABI 5; matrices are f32 exactly as the JS
// Float32Array stores them (r2 factors are f64 half-even roundings cast
// to f32). Mode codes: 0="2.0", 1=upmix71, 2=upmix51, 3=true51,
// 4=true71, 5=downmix71.
// ---------------------------------------------------------------------------

#[inline]
fn round_half_even(x: f64) -> f64 {
    let f = x.floor();
    let diff = x - f;
    if diff > 0.5 {
        f + 1.0
    } else if diff < 0.5 {
        f
    } else if (f as i64) % 2 == 0 {
        f
    } else {
        f + 1.0
    }
}

#[inline]
fn speaker_active(s: usize, mode_code: i32, enhanced: bool) -> bool {
    if s == 3 {
        return enhanced && matches!(mode_code, 1 | 2 | 3 | 4);
    }
    match mode_code {
        0 | 5 => s < 2,
        2 => s < 6,
        3 => s == 0 || s == 1 || s == 2 || s == 6 || s == 7,
        _ => true,
    }
}

/// Per-speaker linear gain (JS upmix71SpeakerGainLin for a resolved mode).
/// chan flags: bit0 = present, bit1 = muted.
#[cfg_attr(feature = "ffi", no_mangle)]
pub extern "C" fn speaker_gain_lin(
    mode_code: i32,
    spk: i32,
    gain_db: f64,
    chan_flags: i32,
    enhanced: i32,
) -> f32 {
    let s = spk.max(0) as usize;
    if s >= SPK || chan_flags & 1 == 0 || chan_flags & 2 != 0 {
        return 0.0;
    }
    if !speaker_active(s, mode_code, enhanced != 0) {
        return 0.0;
    }
    10f64.powf(gain_db / 20.0) as f32
}

/// Full routing matrix/gains/delays (JS computeUpmix71Routing).
/// calib/gains_db: f64[8]; chan flags: u8[8] (bit0 present, bit1 muted);
/// matrix_out f32[64], gains_out f32[8], delays_out f32[8].
#[cfg_attr(feature = "ffi", no_mangle)]
#[allow(clippy::too_many_arguments)]
pub extern "C" fn routing(
    mode_code: i32,
    is_b: i32,
    enhanced: i32,
    lfe_unmuted: i32,
    side_delay: f64,
    rear_delay: f64,
    calib_ptr: *const f64,
    gains_db_ptr: *const f64,
    chan_ptr: *const u8,
    matrix_out: *mut f32,
    gains_out: *mut f32,
    delays_out: *mut f32,
) -> i32 {
    if calib_ptr.is_null() || gains_db_ptr.is_null() || chan_ptr.is_null()
        || matrix_out.is_null() || gains_out.is_null() || delays_out.is_null()
    {
        return 0;
    }
    let calib = unsafe { core::slice::from_raw_parts(calib_ptr, SPK) };
    let gains_db = unsafe { core::slice::from_raw_parts(gains_db_ptr, SPK) };
    let chan = unsafe { core::slice::from_raw_parts(chan_ptr, SPK) };
    let matrix = unsafe { core::slice::from_raw_parts_mut(matrix_out, 64) };
    let gains = unsafe { core::slice::from_raw_parts_mut(gains_out, SPK) };
    let delays = unsafe { core::slice::from_raw_parts_mut(delays_out, SPK) };
    matrix.fill(0.0);
    delays.fill(0.0);
    let is_b = is_b != 0;
    let enhanced = enhanced != 0;
    let clamp_delay = |v: f64| -> f64 {
        if v.is_finite() { v.clamp(0.0, 512.0) } else { 0.0 }
    };
    let mut set = |s: usize, slot: usize, v: f64| {
        matrix[s * 8 + slot] = v as f32;
    };
    match mode_code {
        0 => {
            set(0, 0, 1.0);
            set(1, 1, 1.0);
        }
        1 | 2 => {
            let adj = if is_b { 0.6237 } else { 0.8128 };
            let r2 = |v: f64| round_half_even(v * 100.0) / 100.0;
            let front = r2((if is_b { 1.0 } else { 0.5 }) * adj);
            let side = r2((if is_b { 0.7 } else { 0.3 }) * adj);
            let rear = r2((if is_b { 0.5 } else { 0.3 }) * adj);
            let center = r2((if is_b { 0.7 } else { 0.2 }) * adj);
            set(0, 0, front);
            set(1, 1, front);
            set(2, 0, center);
            set(2, 1, center);
            if enhanced {
                set(3, 0, 0.5);
                set(3, 1, 0.5);
            }
            if is_b {
                set(4, 0, side);
                set(4, 1, -side);
                set(5, 0, -side);
                set(5, 1, side);
                set(6, 0, rear);
                set(6, 1, -rear);
                set(7, 0, -rear);
                set(7, 1, rear);
            } else {
                set(4, 0, side);
                set(5, 1, side);
                set(6, 0, rear);
                set(7, 1, rear);
            }
            if mode_code == 2 {
                matrix[6 * 8..8 * 8].fill(0.0);
            }
            let sd = clamp_delay(side_delay);
            let rd = clamp_delay(rear_delay);
            delays[4] = sd as f32;
            delays[5] = sd as f32;
            delays[6] = rd as f32;
            delays[7] = rd as f32;
            if mode_code == 2 {
                delays[6] = 0.0;
                delays[7] = 0.0;
            }
        }
        4 => {
            set(0, 0, 1.0);
            set(1, 1, 1.0);
            set(2, 2, 1.0);
            if lfe_unmuted != 0 { set(3, 3, 1.0); } else { set(2, 3, 1.0); }
            set(4, 4, 1.0);
            set(5, 5, 1.0);
            set(6, 6, 1.0);
            set(7, 7, 1.0);
        }
        3 => {
            set(0, 0, 1.0);
            set(1, 1, 1.0);
            set(2, 2, 1.0);
            if lfe_unmuted != 0 { set(3, 3, 1.0); } else { set(2, 3, 1.0); }
            set(6, 4, 1.0);
            set(7, 5, 1.0);
        }
        5 => {
            let d = 0.707f64;
            set(0, 0, 1.0); set(0, 2, d); set(0, 3, d); set(0, 4, d); set(0, 6, d);
            set(1, 1, 1.0); set(1, 2, d); set(1, 3, d); set(1, 5, d); set(1, 7, d);
        }
        _ => {}
    }
    for s in 0..SPK {
        let c = calib[s];
        let c = if c.is_nan() { 0.0 } else { c }; // JS Number(x) || 0: NaN -> 0
        delays[s] = (delays[s] as f64 + c).max(0.0) as f32;
        let flags = chan[s] as i32;
        gains[s] = if flags & 1 == 0 || flags & 2 != 0 || !speaker_active(s, mode_code, enhanced) {
            0.0
        } else {
            10f64.powf(gains_db[s] / 20.0) as f32
        };
    }
    1
}

/// Reserve the peak estimator's own IR buffer and return its pointer.
///
/// Separate from `ir_reserve` on purpose: estimating the peak while a BRIR is
/// loaded must not overwrite the live IR staging area.
#[cfg_attr(feature = "ffi", no_mangle)]
pub extern "C" fn peak_ir_reserve(samples: u32) -> *mut f32 {
    unsafe {
        PEAK_IR = vec![0.0; samples as usize];
        PEAK_IR.as_mut_ptr()
    }
}

/// Peak level (dB) of the binaural IR set for one display layout.
///
/// Mirrors the upstream `est_peak_gain_from_dir` estimator behind
/// `computeUpmix71PeakDbFromIr` in `js/briq-surround.js`: per ear the 8 speaker IRs
/// are summed with their channel gains, one real FFT of at least 65 536 points
/// is taken, the magnitude is levelled at the band ends (level_spectrum_ends)
/// and its maximum converted to dB; the ears are combined by max and the result
/// rounded half-even to one decimal.
///
/// Contract: the caller stages `16 * taps` interleaved IR samples
/// ([speaker][ear][tap]) with `ir_reserve`, writes 16 linear channel weights at
/// the start of the staging block, and passes taps, sample rate and band limits.
/// Returns -120.0 when the inputs are missing.
#[cfg_attr(feature = "ffi", no_mangle)]
pub extern "C" fn peak_db_from_ir(taps: u32, rate: f32, lo_hz: f32, hi_hz: f32) -> f32 {
    let taps = taps as usize;
    let staged = unsafe { core::ptr::addr_of!(PEAK_IR).as_ref() }.map(Vec::as_slice).unwrap_or(&[]);
    let weights = unsafe { core::ptr::addr_of!(STAGING).as_ref() }.map(|s| &s[..16]).unwrap_or(&[0.0; 16]);
    if taps == 0 || staged.len() < 16 * taps || rate <= 0.0 {
        return -120.0;
    }

    let n_fft = (2 * taps).next_power_of_two().max(65536);
    let half = n_fft / 2 + 1;
    let mut planner = realfft::RealFftPlanner::<f32>::new();
    let r2c = planner.plan_fft_forward(n_fft);
    let mut input = r2c.make_input_vec();
    let mut output = r2c.make_output_vec();

    let mut peak_db = -120.0f32;
    for ear in 0..2 {
        input.fill(0.0);
        for spk in 0..8 {
            let w = weights[spk * 2 + ear];
            if w == 0.0 {
                continue;
            }
            let base = (spk * 2 + ear) * taps;
            for i in 0..taps {
                input[i] += staged[base + i] * w;
            }
        }
        if r2c.process(&mut input, &mut output).is_err() {
            return -120.0;
        }
        let bin_hz = rate / n_fft as f32;
        let lo_bin = (lo_hz / bin_hz).floor().max(0.0) as usize;
        let hi_bin = ((hi_hz / bin_hz).floor() as usize).min(half - 1);
        let mut mx = 0.0f32;
        for b in 0..half {
            // outside the band, the edge bin's value is used
            let bb = if b < lo_bin { lo_bin } else if b >= hi_bin { hi_bin.saturating_sub(1).max(lo_bin) } else { b };
            let mag = output[bb].norm();
            if mag > mx {
                mx = mag;
            }
        }
        if mx > 0.0 {
            peak_db = peak_db.max(20.0 * mx.log10());
        }
    }

    // upstream rounds to one decimal, half to even
    let scaled = peak_db * 10.0;
    let floor = scaled.floor();
    let rounded = if (scaled - floor - 0.5).abs() < 1e-6 {
        if (floor as i64) & 1 == 0 { floor } else { floor + 1.0 }
    } else {
        scaled.round()
    };
    rounded / 10.0
}

// ---------------------------------------------------------------------------
// Non-realtime preparation exports (js/briq-surround.js prep paths).
// Additive exports under ABI 5: the realtime process()/load_ir() surface is
// untouched. All functions operate on caller-staged f32 buffers allocated
// with alloc_bytes and are only called from the main-thread instance.
// JS originals remain as bootstrap/fallback at each call site.
// ---------------------------------------------------------------------------

/// Zeroed byte allocation (8-byte aligned), freed with `free_bytes`.
/// Mirrors ash-core's allocation pair for the prep staging buffers.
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

/// First index of maximum |sample| within the first `search_n` samples
/// (mirrors the peak search in JS `measureDirectWindow`).
#[inline]
fn peak_abs(seg: &[f32], search_n: usize) -> usize {
    let n = search_n.min(seg.len()).max(1);
    let mut pk = -1.0f32;
    let mut peak = 0usize;
    for i in 0..n {
        let a = seg[i].abs();
        if a > pk {
            pk = a;
            peak = i;
        }
    }
    peak
}

fn js_round(x: f64) -> usize {
    x.round().max(0.0) as usize
}

/// Measured direct-arrival window [lo, hi] (mirrors JS `measureDirectWindow`
/// on precomputed magnitudes supplied by `abs_at`).
fn direct_window(len: usize, search_n: usize, abs_at: impl Fn(usize) -> f64) -> (usize, usize) {
    let n = search_n.min(len).max(1);
    let mut pk = -1.0f64;
    let mut peak = 0usize;
    for i in 0..n {
        let a = abs_at(i);
        if a > pk {
            pk = a;
            peak = i;
        }
    }
    if !(pk > 0.0) {
        return (0, (len - 1).min(16));
    }
    let thr = pk * 0.1;
    let mut lo = peak;
    while lo > 0 && abs_at(lo - 1) > thr {
        lo -= 1;
    }
    let mut hi = peak;
    while hi + 1 < len && abs_at(hi + 1) > thr {
        hi += 1;
    }
    let cap_half = (16.0f64).max((n as f64 * 0.15).round()) as usize;
    let half_l = cap_half.min((((peak - lo) * 6) as f64).ceil() as usize).max(16);
    let half_r = cap_half.min((((hi - peak) * 6) as f64).ceil() as usize).max(16);
    (peak.saturating_sub(half_l), (peak + half_r).min(len - 1))
}

fn apply_window_gain(seg: &mut [f32], lo: usize, hi: usize, gain_lin: f64) {
    let span = (hi - lo).max(1) as f64;
    let cut = 1.0 - gain_lin;
    for i in lo..=hi {
        let u = (i - lo) as f64 / span;
        let hann = 0.5 - 0.5 * (2.0 * std::f64::consts::PI * u).cos();
        seg[i] = (seg[i] as f64 * (1.0 - hann * cut)) as f32;
    }
}

/// Direct-arrival attenuation over the staged 16-path set, in place.
/// `center_only = 0`: FL/FR own windows plus the common center window
/// (JS `applyFrontDirectAttenuationSegs`); `1`: center only
/// (JS `applyCenterDirectAttenuationSegs`). `search_n` as JS computes it.
#[cfg_attr(feature = "ffi", no_mangle)]
pub extern "C" fn prep_direct_attenuation(
    floats_ptr: *mut f32,
    taps: i32,
    search_n: i32,
    gain_lin: f64,
    center_only: i32,
) {
    if floats_ptr.is_null() || taps <= 0 || search_n <= 0 {
        return;
    }
    let taps = taps as usize;
    let search_n = search_n as usize;
    fn seg_mut<'a>(floats: &'a mut [f32], s: usize, ear: usize, taps: usize) -> &'a mut [f32] {
        &mut floats[(s * 2 + ear) * taps..(s * 2 + ear + 1) * taps]
    }
    let floats = unsafe { core::slice::from_raw_parts_mut(floats_ptr, 16 * taps) };
    if center_only == 0 {
        for s in 0..2 {
            for ear in 0..2 {
                let (lo, hi) = {
                    let sg = seg_mut(floats, s, ear, taps);
                    direct_window(taps, search_n, |i| sg[i].abs() as f64)
                };
                apply_window_gain(seg_mut(floats, s, ear, taps), lo, hi, gain_lin);
            }
        }
    }
    // Center (speaker 2): one common window from |L| + |R|.
    let comb: Vec<f64> = (0..taps)
        .map(|i| floats[4 * taps + i].abs() as f64 + floats[5 * taps + i].abs() as f64)
        .collect();
    let (lo, hi) = direct_window(taps, search_n, |i| comb[i]);
    apply_window_gain(seg_mut(floats, 2, 0, taps), lo, hi, gain_lin);
    apply_window_gain(seg_mut(floats, 2, 1, taps), lo, hi, gain_lin);
}

/// Center-pair symmetrization in place: both center ears take the mean
/// (JS `symmetrizeCenterPairInFloats`).
#[cfg_attr(feature = "ffi", no_mangle)]
pub extern "C" fn prep_symmetrize(floats_ptr: *mut f32, taps: i32) {
    if floats_ptr.is_null() || taps <= 0 {
        return;
    }
    let taps = taps as usize;
    let floats = unsafe { core::slice::from_raw_parts_mut(floats_ptr, 16 * taps) };
    let (l, r) = floats.split_at_mut(5 * taps);
    let l = &mut l[4 * taps..5 * taps];
    let r = &mut r[..taps];
    for i in 0..taps {
        let avg = (0.5 * (l[i] as f64 + r[i] as f64)) as f32;
        l[i] = avg;
        r[i] = avg;
    }
}

/// Early/late boundary per JS `measureTailBoundary`.
fn tail_boundary(seg: &[f32], fs: f64) -> usize {
    let len = seg.len();
    let search_n = js_round(0.010 * fs).max(32).min(len.max(1));
    let peak = peak_abs(seg, search_n);
    let block = js_round(0.005 * fs).max(8);
    let n_blocks = ((len - peak) / block).max(1);
    let mut env = vec![0.0f64; n_blocks];
    for b in 0..n_blocks {
        let s0 = peak + b * block;
        let e: f64 = seg[s0..(s0 + block).min(len)].iter().map(|&v| (v as f64) * (v as f64)).sum();
        env[b] = (e / block as f64).sqrt();
    }
    let mut reference = 0.0f64;
    for b in 0..n_blocks.min(3) {
        reference = reference.max(env[b]);
    }
    let lo_bound = peak + js_round(0.005 * fs);
    let hi_bound = (peak + js_round(0.120 * fs)).min(len);
    if !(reference > 0.0) {
        return hi_bound.min(lo_bound);
    }
    let mut b = 1usize;
    while b + 3 < n_blocks {
        if env[b] < reference * 0.1
            && env[b + 1] < reference * 0.178
            && env[b + 2] < reference * 0.178
            && env[b + 3] < reference * 0.178
        {
            return (peak + b * block).clamp(lo_bound, hi_bound);
        }
        b += 1;
    }
    hi_bound
}

/// Late-tail allpass decorrelation for one segment, in place
/// (JS `applyTailDecorrelationSegs` per-path body; `p` is the global
/// segment index 0..16 and seeds the LCG exactly as JS).
fn tail_decorrelate_seg(seg: &mut [f32], fs: f64, p: usize) {
    let len = seg.len();
    if len == 0 {
        return;
    }
    let fade = js_round(0.005 * fs).max(16);
    let boundary = tail_boundary(seg, fs);
    if boundary + fade + 64 >= len {
        return;
    }
    let mut seed: u32 = 0x9E37_79B9 ^ ((p as u32 + 1).wrapping_mul(2_654_435_761)) ^ (len as u32);
    let mut rnd = move || {
        seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        seed as f64 / 4_294_967_296.0
    };
    let sections = [
        (0.65f64, js_round((0.003 + 0.017 * rnd()) * fs).max(8)),
        (0.45f64, js_round((0.003 + 0.017 * rnd()) * fs).max(8)),
    ];
    let max_d = sections[1].1.max(sections[0].1);
    let start = boundary.saturating_sub(max_d);
    let clen = len - start;
    let mut cur: Vec<f64> = seg[start..].iter().map(|&v| v as f64).collect();
    for &(g, d) in &sections {
        let mut out = vec![0.0f64; clen];
        for n in 0..clen {
            let xd = if n >= d { cur[n - d] } else { 0.0 };
            let yd = if n >= d { out[n - d] } else { 0.0 };
            out[n] = xd + g * yd - g * cur[n];
        }
        cur = out;
    }
    let mut e_orig = 0.0f64;
    let mut e_proc = 0.0f64;
    for i in boundary..len {
        let o = seg[i] as f64;
        let q = cur[i - start];
        e_orig += o * o;
        e_proc += q * q;
    }
    let scale = if e_proc > 0.0 && e_orig > 0.0 { (e_orig / e_proc).sqrt() } else { 1.0 };
    let fade_end = (boundary + fade).min(len);
    for i in boundary..fade_end {
        let u = (i - boundary) as f64 / fade as f64;
        let w = 0.5 - 0.5 * (std::f64::consts::PI * u).cos();
        let orig = seg[i] as f64;
        seg[i] = (orig * (1.0 - w) + cur[i - start] * scale * w) as f32;
    }
    for i in fade_end..len {
        seg[i] = (cur[i - start] * scale) as f32;
    }
}

/// Tail decorrelation over all 16 staged segments, in place.
#[cfg_attr(feature = "ffi", no_mangle)]
pub extern "C" fn prep_tail_decorrelate(floats_ptr: *mut f32, taps: i32, fs: f64) {
    if floats_ptr.is_null() || taps <= 0 || !(fs > 0.0) {
        return;
    }
    let taps = taps as usize;
    let floats = unsafe { core::slice::from_raw_parts_mut(floats_ptr, 16 * taps) };
    for p in 0..16 {
        let seg = &mut floats[p * taps..(p + 1) * taps];
        tail_decorrelate_seg(seg, fs, p);
    }
}

/// Collapsed stereo render: bake routing gains/delays (and the 120 Hz LFE
/// lowpass for speaker 3) into 4 collapsed paths (mirrors JS
/// `computeCollapsedRender`'s loops on precomputed routing).
/// `matrix` is 8x8 f64 [speaker][basis], `gains`/`delays` 8 f64,
/// `lp` is [b0, b1, b2, a1, a2] f64. `out` holds `4 * out_taps` f32 and is
/// zero-filled by the caller (routing sums accumulate into it).
/// Returns `out_taps` on success, 0 on invalid arguments.
#[cfg_attr(feature = "ffi", no_mangle)]
pub extern "C" fn collapsed_render(
    in_ptr: *const f32,
    taps: i32,
    matrix_ptr: *const f64,
    gains_ptr: *const f64,
    delays_ptr: *const f64,
    lp_ptr: *const f64,
    lfe_tail: i32,
    out_ptr: *mut f32,
    out_taps: i32,
) -> i32 {
    if in_ptr.is_null() || matrix_ptr.is_null() || gains_ptr.is_null() || delays_ptr.is_null()
        || lp_ptr.is_null() || out_ptr.is_null()
    {
        return 0;
    }
    let taps = taps.max(0) as usize;
    let out_taps = out_taps.max(0) as usize;
    let lfe_tail = lfe_tail.max(0) as usize;
    if taps == 0 || out_taps < taps {
        return 0;
    }
    let inp = unsafe { core::slice::from_raw_parts(in_ptr, 16 * taps) };
    let matrix = unsafe { core::slice::from_raw_parts(matrix_ptr, 64) };
    let gains = unsafe { core::slice::from_raw_parts(gains_ptr, 8) };
    let delays = unsafe { core::slice::from_raw_parts(delays_ptr, 8) };
    let lp = unsafe { core::slice::from_raw_parts(lp_ptr, 5) };
    let out = unsafe { core::slice::from_raw_parts_mut(out_ptr, 4 * out_taps) };

    for b in 0..2 {
        for ear in 0..2 {
            let acc = &mut out[(b * 2 + ear) * out_taps..(b * 2 + ear + 1) * out_taps];
            for s in 0..8 {
                let w = matrix[s * 8 + b] * gains[s];
                if w == 0.0 {
                    continue;
                }
                let d_tot = delays[s].max(0.0);
                let d_int = d_tot.floor() as usize;
                let frac = d_tot - d_int as f64;
                let src = &inp[(s * 2 + ear) * taps..(s * 2 + ear + 1) * taps];
                if s == 3 {
                    // LFE: fused DF1 lowpass (zero-padded past `taps`),
                    // f64 arithmetic exactly as the JS bake.
                    let src_len = taps + lfe_tail;
                    let (mut x1, mut x2, mut y1, mut y2) = (0.0f64, 0.0f64, 0.0f64, 0.0f64);
                    for i in 0..src_len {
                        let xv = if i < taps { src[i] as f64 } else { 0.0 };
                        let y = lp[0] * xv + lp[1] * x1 + lp[2] * x2 - lp[3] * y1 - lp[4] * y2;
                        x2 = x1;
                        x1 = xv;
                        y2 = y1;
                        y1 = y;
                        let v = y * w;
                        let j = i + d_int;
                        if j < out_taps {
                            acc[j] = (acc[j] as f64 + v * (1.0 - frac)) as f32;
                            if frac > 0.0 && j + 1 < out_taps {
                                acc[j + 1] = (acc[j + 1] as f64 + v * frac) as f32;
                            }
                        }
                    }
                } else {
                    let wf = w as f32;
                    let a1 = (1.0 - frac) as f32;
                    let a2 = frac as f32;
                    if frac == 0.0 {
                        for i in 0..taps {
                            let j = i + d_int;
                            if j < out_taps {
                                acc[j] += src[i] * wf * a1;
                            }
                        }
                    } else {
                        for i in 0..taps {
                            let j = i + d_int;
                            if j < out_taps {
                                let v = src[i] * wf;
                                acc[j] += v * a1;
                                if j + 1 < out_taps {
                                    acc[j + 1] += v * a2;
                                }
                            }
                        }
                    }
                }
            }
        }
    }
    out_taps as i32
}

/// Neighbor-direction blend for one ear (mirrors JS `blendNeighborPair`):
/// peak-aligns by integer shift, blends, restores the main segment's energy.
#[cfg_attr(feature = "ffi", no_mangle)]
pub extern "C" fn blend_neighbor_pair(
    main_ptr: *const f32,
    neigh_ptr: *const f32,
    len: i32,
    search_n: i32,
    w: f64,
    out_ptr: *mut f32,
) -> i32 {
    if main_ptr.is_null() || neigh_ptr.is_null() || out_ptr.is_null() || len <= 0 || search_n <= 0 {
        return 0;
    }
    let len = len as usize;
    let main_seg = unsafe { core::slice::from_raw_parts(main_ptr, len) };
    let neigh_seg = unsafe { core::slice::from_raw_parts(neigh_ptr, len) };
    let out = unsafe { core::slice::from_raw_parts_mut(out_ptr, len) };
    let pk_m = peak_abs(main_seg, search_n as usize) as i64;
    let pk_n = peak_abs(neigh_seg, search_n as usize) as i64;
    let shift = pk_m - pk_n;
    let mut e_main = 0.0f64;
    let mut e_out = 0.0f64;
    for i in 0..len {
        let j = i as i64 - shift;
        let nv = if j >= 0 && (j as usize) < len { neigh_seg[j as usize] as f64 } else { 0.0 };
        let m = main_seg[i] as f64;
        let v = (1.0 - w) * m + w * nv;
        out[i] = v as f32;
        e_main += m * m;
        e_out += v * v;
    }
    if e_out > 0.0 && e_main > 0.0 {
        let s = (e_main / e_out).sqrt();
        for v in out.iter_mut() {
            *v = (*v as f64 * s) as f32;
        }
    }
    1
}

/// Onset auto-calibration trims (mirrors JS `computeUpmix71CalibTrims`).
/// Writes 8 fractional peaks and 8 trims as f64; returns the median peak.
#[cfg_attr(feature = "ffi", no_mangle)]
pub extern "C" fn calib_trims(
    floats_ptr: *const f32,
    taps: i32,
    search_n: i32,
    peaks_out: *mut f64,
    trims_out: *mut f64,
) -> f64 {
    if floats_ptr.is_null() || peaks_out.is_null() || trims_out.is_null() || taps <= 0 || search_n <= 0 {
        return f64::NAN;
    }
    let taps = taps as usize;
    let search_n = search_n as usize;
    let floats = unsafe { core::slice::from_raw_parts(floats_ptr, 16 * taps) };
    let peak_frac = |seg: &[f32]| -> f64 {
        let p = peak_abs(seg, search_n);
        let a0 = if p > 0 { seg[p - 1].abs() as f64 } else { 0.0 };
        let a1 = seg[p].abs() as f64;
        let a2 = if p + 1 < seg.len() { seg[p + 1].abs() as f64 } else { 0.0 };
        let den = a0 - 2.0 * a1 + a2;
        let mut off = if den < 0.0 { 0.5 * (a0 - a2) / den } else { 0.0 };
        if !off.is_finite() {
            off = 0.0;
        }
        p as f64 + off.clamp(-1.0, 1.0)
    };
    let mut peaks = [0.0f64; 8];
    for s in 0..8 {
        let seg_l = &floats[(s * 2) * taps..(s * 2 + 1) * taps];
        let seg_r = &floats[(s * 2 + 1) * taps..(s * 2 + 2) * taps];
        peaks[s] = if s == 2 {
            0.5 * (peak_frac(seg_l) + peak_frac(seg_r))
        } else if s == 1 || s == 5 || s == 7 {
            peak_frac(seg_r)
        } else {
            peak_frac(seg_l)
        };
    }
    let act_idx = [0usize, 1, 2, 4, 5, 6, 7];
    let mut act: Vec<f64> = act_idx.iter().map(|&i| peaks[i]).collect();
    act.sort_by(|a, b| a.partial_cmp(b).unwrap_or(core::cmp::Ordering::Equal));
    let median = act[act.len() >> 1];
    let mut trims = [0.0f64; 8];
    let mut mn = f64::INFINITY;
    for &s in &act_idx {
        trims[s] = median - peaks[s];
        if trims[s] < mn {
            mn = trims[s];
        }
    }
    if mn < 0.0 {
        for t in trims.iter_mut() {
            *t -= mn;
        }
    }
    trims[3] = 0.0;
    unsafe {
        core::ptr::copy_nonoverlapping(peaks.as_ptr(), peaks_out, 8);
        core::ptr::copy_nonoverlapping(trims.as_ptr(), trims_out, 8);
    }
    median
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `process` must not allocate (AudioWorklet render thread). The
    /// engine is initialized, IR loaded, and warmed (routing plan built,
    /// FFT stages settled) before the guard window; the window spans
    /// 32 quanta so larger convolver stages come due inside it.
    #[test]
    fn process_does_not_allocate() {
        init(48000.0);
        let p = unsafe { core::slice::from_raw_parts_mut(params_ptr(), PARAM_WORDS) };
        for v in p.iter_mut() { *v = 0.0; }
        p[PARAM_COEF] = 0.5; // speaker 0 <- slot 0
        p[PARAM_COEF + SLOTS + 1] = 0.5; // speaker 1 <- slot 1
        p[PARAM_GAIN] = 1.0;
        p[PARAM_GAIN + 1] = 1.0;
        p[PARAM_PREAMP] = 1.0;
        p[PARAM_TAPS] = 256.0;
        p[PARAM_FRAC] = 0.25;
        let taps = 256usize;
        let ir_ptr = ir_reserve((SPK * 2 * taps) as u32);
        assert!(!ir_ptr.is_null());
        let ir = unsafe { core::slice::from_raw_parts_mut(ir_ptr, SPK * 2 * taps) };
        for v in ir.iter_mut() { *v = 0.0; }
        ir[0] = 1.0;
        ir[3] = 0.2;
        load_ir();
        let base = staging_ptr() as usize;
        let stage = unsafe { core::slice::from_raw_parts_mut(staging_ptr(), 10 * MAXF) };
        for v in stage.iter_mut() { *v = 0.0; }
        for i in 0..128 {
            stage[i] = ((i as f32) * 0.01).sin() * 0.5;
            stage[MAXF + i] = ((i as f32) * 0.013).cos() * 0.5;
        }
        let out_l = base + 8 * MAXF * 4;
        let out_r = base + 9 * MAXF * 4;
        process(base, out_l, out_r, Q as i32); // warm: plan + lazy stages
        alloc_counter::start();
        for _ in 0..32 {
            process(base, out_l, out_r, Q as i32);
        }
        let n = alloc_counter::stop();
        assert_eq!(n, 0, "process allocated {n} time(s)");
    }

    #[test]
    fn dezipper_matches_closed_form() {
        // init() dezipper coeff: 1 - exp(-1/(0.01*sr)) evaluated by the
        // 4th-order Taylor form used in Engine::new.
        let sr = 48000.0f32;
        let e = Engine::new(sr);
        let exact = 1.0f32 - (-1.0f32 / (0.010 * sr)).exp();
        assert!((e.dezip - exact).abs() < 1e-6, "{} vs {}", e.dezip, exact);
    }
}
