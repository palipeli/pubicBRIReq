//! Partitioned overlap-save convolution over real FFTs: 8 speaker inputs
//! -> 16 paths (2 ears x 8 speakers) -> 2 ear outputs, accumulated into a
//! shared output ring that the host drains.
//!
//! Two engines share this API (selected by build variant):
//! - PART=512 build: uniformly partitioned (block 512, latency 512).
//! - PART=128 builds: multi-resolution ladder (briq-style stages, block
//!   128 head covering taps [0,512), then doubling blocks/offsets up to
//!   4096) with zero added latency — the 128 head stage runs before the
//!   host drains each quantum, and every later stage has offset >= 2*block
//!   so its contributions land in the ring before their drain time.
//!   Long-tail spectral MACs drop ~10x vs uniform-128.
//!
//! Per-ear spectral summation before a single inverse FFT (2 per block,
//! not 16), real FFTs throughout, SIMD complex MAC where available.
//! All allocation happens at load; the per-chunk path never allocates.
//! Per-speaker integer/fractional delays are applied in the FFT gather
//! (delayed-signal timeline), so stage output alignment is uniform.

use realfft::{ComplexToReal, RealFftPlanner, RealToComplex};
use rustfft::num_complex::Complex;
use std::sync::Arc;

pub const SPK: usize = 8;
pub const PATHS: usize = 16;

#[cfg(upmix512)]
pub const PART: usize = 512;
#[cfg(not(upmix512))]
pub const PART: usize = 128;
pub const FFTN: usize = 2 * PART;
pub const BINS: usize = PART + 1;
/// Added block latency: 512-build emits one block ahead; ladder is zero.
#[cfg(upmix512)]
pub const LATENCY: usize = PART;
#[cfg(not(upmix512))]
pub const LATENCY: usize = 0;
pub const RING_OUT: usize = 32768;

pub type DelayFrac = [(i32, f32); SPK];

fn next_pow2(v: usize) -> usize {
    let mut p = 1usize;
    while p < v {
        p <<= 1;
    }
    p
}

/// History ring must retain the widest gather window plus max delay
/// (side/rear 512 + calibration 512) and fractional lookback.
pub fn hist_ring_for(window: usize) -> usize {
    next_pow2(window + 2048)
}

/// Complex MAC `acc += x * h` on interleaved [re, im] f32 slices (SIMD on
/// wasm32+simd128, scalar otherwise). Same kernel shape as briq's convolver.
#[inline]
pub fn mac_complex(acc: &mut [f32], x: &[f32], h: &[f32]) {
    debug_assert_eq!(acc.len(), x.len());
    debug_assert_eq!(acc.len(), h.len());
    #[cfg(all(target_arch = "wasm32", target_feature = "simd128"))]
    unsafe {
        use core::arch::wasm32::*;
        let n = acc.len();
        let ap = acc.as_mut_ptr();
        let xp = x.as_ptr();
        let hp = h.as_ptr();
        let mut i = 0usize;
        while i + 4 <= n {
            let a = v128_load(ap.add(i) as *const v128);
            let xv = v128_load(xp.add(i) as *const v128);
            let hv = v128_load(hp.add(i) as *const v128);
            let hs = i32x4_shuffle::<1, 0, 3, 2>(hv, hv); // [hi, hr, hi, hr]
            let p = f32x4_mul(xv, hv);
            let q = f32x4_mul(xv, hs);
            let ps = i32x4_shuffle::<1, 0, 3, 2>(p, p);
            let qs = i32x4_shuffle::<1, 0, 3, 2>(q, q);
            let re = f32x4_sub(p, ps);
            let im = f32x4_add(q, qs);
            let out = i32x4_shuffle::<0, 4, 2, 6>(re, im);
            v128_store(ap.add(i) as *mut v128, f32x4_add(a, out));
            i += 4;
        }
        while i < n {
            let xr = *xp.add(i);
            let xi = *xp.add(i + 1);
            let hr = *hp.add(i);
            let hi = *hp.add(i + 1);
            *ap.add(i) += xr * hr - xi * hi;
            *ap.add(i + 1) += xr * hi + xi * hr;
            i += 2;
        }
        return;
    }
    #[allow(unreachable_code)]
    {
        let mut i = 0usize;
        while i < acc.len() {
            let xr = x[i];
            let xi = x[i + 1];
            let hr = h[i];
            let hi = h[i + 1];
            acc[i] += xr * hr - xi * hi;
            acc[i + 1] += xr * hi + xi * hr;
            i += 2;
        }
    }
}

fn drain_ring(
    out_ring: &mut [f32],
    read_total: &mut u64,
    out_l: &mut [f32],
    out_r: &mut [f32],
    max_n: usize,
    abs_written: u64,
) -> (usize, u64) {
    // Readable = samples in completed blocks (FIFO semantics of the old
    // core: a block enters the readable stream when its emit completes,
    // so block-fed and quantum-fed streams match the old alignment).
    let completed = abs_written - (abs_written % PART as u64);
    let readable = completed.saturating_sub(*read_total);
    let n = (max_n as u64).min(readable) as usize;
    let start = *read_total;
    let mask = RING_OUT - 1;
    for i in 0..n {
        let idx = ((start as usize) + i) & mask;
        out_l[i] = out_ring[idx];
        out_r[i] = out_ring[RING_OUT + idx];
        out_ring[idx] = 0.0;
        out_ring[RING_OUT + idx] = 0.0;
    }
    *read_total += n as u64;
    (n, start)
}

fn global_peak(ir: &[f32], taps: usize) -> f32 {
    let mut g = 0.0f32;
    for p in 0..PATHS {
        let base = p * taps;
        let avail = (ir.len().saturating_sub(base)).min(taps);
        for &v in &ir[base..base + avail] {
            let a = v.abs();
            if a > g { g = a; }
        }
    }
    g
}

// ===========================================================================
// Uniform engine (PART=512 build)
// ===========================================================================

#[cfg(upmix512)]
pub struct UniformConvolver {
    fwd: Arc<dyn RealToComplex<f32>>,
    inv: Arc<dyn ComplexToReal<f32>>,
    scratch_fwd: Vec<Complex<f32>>,
    scratch_inv: Vec<Complex<f32>>,
    h_spec: Vec<Complex<f32>>,
    x_spec: Vec<Complex<f32>>,
    active_idx: Vec<u32>,
    active_off: [usize; PATHS + 1],
    acc: Vec<Complex<f32>>,
    time_in: Vec<f32>,
    time_out: Vec<f32>,
    out_ring: Vec<f32>,
    read_total: u64,
    block_ctr: u64,
    pub parts: usize,
}

#[cfg(upmix512)]
impl UniformConvolver {
    pub fn new() -> Self {
        let mut planner = RealFftPlanner::<f32>::new();
        let fwd = planner.plan_fft_forward(FFTN);
        let inv = planner.plan_fft_inverse(FFTN);
        UniformConvolver {
            scratch_fwd: vec![Complex::new(0.0, 0.0); fwd.get_scratch_len()],
            scratch_inv: vec![Complex::new(0.0, 0.0); inv.get_scratch_len()],
            fwd,
            inv,
            h_spec: Vec::new(),
            x_spec: Vec::new(),
            active_idx: Vec::new(),
            active_off: [0; PATHS + 1],
            acc: vec![Complex::new(0.0, 0.0); BINS],
            time_in: vec![0.0; FFTN],
            time_out: vec![0.0; FFTN],
            out_ring: vec![0.0; 2 * RING_OUT],
            read_total: 0,
            block_ctr: 0,
            parts: 0,
        }
    }

    pub fn required_hist_ring(&self) -> usize {
        hist_ring_for(FFTN)
    }

    pub fn reset_streams(&mut self) {
        for v in self.x_spec.iter_mut() {
            *v = Complex::new(0.0, 0.0);
        }
        for v in self.out_ring.iter_mut() {
            *v = 0.0;
        }
        self.read_total = 0;
        self.block_ctr = 0;
    }

    pub fn load(&mut self, ir: &[f32], taps: usize) {
        let taps = taps.max(1);
        let parts = taps.div_ceil(PART);
        let sample = |path: usize, k: usize| -> f32 {
            let idx = path * taps + k;
            if idx < ir.len() { ir[idx] } else { 0.0 }
        };
        let thr = global_peak(ir, taps) * 3.1623e-5;
        self.active_idx.clear();
        self.active_off[0] = 0;
        for path in 0..PATHS {
            for part in 0..parts {
                let active = if part == 0 {
                    true
                } else {
                    let avail = (taps - part * PART).min(PART);
                    let mut mx = 0.0f32;
                    for i in 0..avail {
                        let a = sample(path, part * PART + i).abs();
                        if a > mx { mx = a; }
                    }
                    mx > thr
                };
                if active {
                    self.active_idx.push(part as u32);
                }
            }
            self.active_off[path + 1] = self.active_idx.len();
        }
        self.h_spec = vec![Complex::new(0.0, 0.0); PATHS * parts * BINS];
        self.x_spec = vec![Complex::new(0.0, 0.0); SPK * parts * BINS];
        self.parts = parts;
        let UniformConvolver {
            fwd,
            scratch_fwd,
            h_spec,
            time_in,
            ..
        } = self;
        for path in 0..PATHS {
            for part in 0..parts {
                time_in.fill(0.0);
                let avail = (taps - part * PART).min(PART);
                for i in 0..avail {
                    time_in[i] = sample(path, part * PART + i);
                }
                let dst = (path * parts + part) * BINS;
                let _ = fwd.process_with_scratch(time_in, &mut h_spec[dst..dst + BINS], scratch_fwd);
            }
        }
        self.reset_streams();
    }

    pub fn on_chunk(
        &mut self,
        hist: &[f32],
        hist_ring: usize,
        abs_end: u64,
        delay_frac: &DelayFrac,
        active_spk: &[bool; SPK],
        delayed_silence: u64,
    ) {
        if self.parts == 0 || abs_end % PART as u64 != 0 {
            return;
        }
        let head = self.block_ctr;
        // Silence fast path: retained spectra are the last `parts` block
        // windows (oldest starts at abs_end - (parts + 1) * PART); when the
        // delayed-signal silent run covers that span every MAC term is
        // exactly zero. Zero-fill the current slot and advance.
        if delayed_silence >= (self.parts as u64 + 1) * PART as u64 {
            let slot = (head % self.parts as u64) as usize;
            for s in 0..SPK {
                let dst = (s * self.parts + slot) * BINS;
                for v in &mut self.x_spec[dst..dst + BINS] {
                    *v = Complex::new(0.0, 0.0);
                }
            }
            self.block_ctr += 1;
            return;
        }
        let mask = hist_ring - 1;
        for s in 0..SPK {
            let slot = (head % self.parts as u64) as usize;
            let dst = (s * self.parts + slot) * BINS;
            if !active_spk[s] {
                for v in &mut self.x_spec[dst..dst + BINS] {
                    *v = Complex::new(0.0, 0.0);
                }
                continue;
            }
            let (delay, frac) = delay_frac[s];
            let end = abs_end as i64 - delay as i64;
            {
                let base = s * hist_ring;
                let time_in = &mut self.time_in;
                if frac > 0.0 {
                    for i in 0..FFTN {
                        let t = end - FFTN as i64 + i as i64;
                        let v0 = hist[base + ((t as u64) & mask as u64) as usize];
                        let v1 = hist[base + (((t - 1) as u64) & mask as u64) as usize];
                        time_in[i] = v0 * (1.0 - frac) + v1 * frac;
                    }
                } else {
                    let start = ((end - FFTN as i64) as u64 & mask as u64) as usize;
                    let first = FFTN.min(hist_ring - start);
                    time_in[..first].copy_from_slice(&hist[base + start..base + start + first]);
                    if first < FFTN {
                        time_in[first..FFTN]
                            .copy_from_slice(&hist[base..base + (FFTN - first)]);
                    }
                }
            }
            let UniformConvolver {
                fwd,
                scratch_fwd,
                x_spec,
                time_in,
                ..
            } = self;
            let _ = fwd.process_with_scratch(time_in, &mut x_spec[dst..dst + BINS], scratch_fwd);
        }
        let scale = 1.0 / FFTN as f32;
        let seg_start = abs_end - PART as u64;
        for ear in 0..2 {
            self.acc.fill(Complex::new(0.0, 0.0));
            {
                let acc_f32: &mut [f32] = unsafe {
                    std::slice::from_raw_parts_mut(self.acc.as_mut_ptr() as *mut f32, 2 * BINS)
                };
                for s in 0..SPK {
                    if !active_spk[s] {
                        continue;
                    }
                    let path = s * 2 + ear;
                    for &part in &self.active_idx[self.active_off[path]..self.active_off[path + 1]] {
                        let part = part as usize;
                        let slot = ((head + self.parts as u64 - part as u64) % self.parts as u64) as usize;
                        let xoff = (s * self.parts + slot) * BINS;
                        let hoff = (path * self.parts + part) * BINS;
                        let (x_f32, h_f32) = unsafe {
                            (
                                std::slice::from_raw_parts(
                                    self.x_spec[xoff..].as_ptr() as *const f32, 2 * BINS),
                                std::slice::from_raw_parts(
                                    self.h_spec[hoff..].as_ptr() as *const f32, 2 * BINS),
                            )
                        };
                        mac_complex(acc_f32, x_f32, h_f32);
                    }
                }
            }
            self.acc[0].im = 0.0;
            self.acc[BINS - 1].im = 0.0;
            let UniformConvolver {
                inv,
                scratch_inv,
                acc,
                time_out,
                out_ring,
                ..
            } = self;
            let _ = inv.process_with_scratch(acc, time_out, scratch_inv);
            for i in 0..PART {
                let idx = ((seg_start as usize) + i) & (RING_OUT - 1);
                out_ring[ear * RING_OUT + idx] += time_out[PART + i] * scale;
            }
        }
        self.block_ctr += 1;
    }

    pub fn drain_raw(
        &mut self,
        out_l: &mut [f32],
        out_r: &mut [f32],
        max_n: usize,
        abs_written: u64,
    ) -> (usize, u64) {
        drain_ring(&mut self.out_ring, &mut self.read_total, out_l, out_r, max_n, abs_written)
    }
}

#[cfg(upmix512)]
pub type Convolver = UniformConvolver;

// ===========================================================================
// Ladder engine (PART=128 builds, zero added latency)
// ===========================================================================

#[cfg(not(upmix512))]
const MAX_BLOCK: usize = 4096;

#[cfg(not(upmix512))]
struct Stage {
    block: usize,
    offset: usize,
    partitions: usize,
    bins: usize,
    n: usize,
    fwd: Arc<dyn RealToComplex<f32>>,
    inv: Arc<dyn ComplexToReal<f32>>,
    scratch_fwd: Vec<Complex<f32>>,
    scratch_inv: Vec<Complex<f32>>,
    /// [path][partition][bins]
    ir_spec: Vec<Complex<f32>>,
    /// Flat active partition indices per path (pruning mask, compacted).
    active_idx: Vec<u32>,
    active_off: [usize; PATHS + 1],
    /// [input][depth][bins] input spectra ring; depth = partitions + 1.
    in_spec: Vec<Complex<f32>>,
    depth: usize,
    /// [output][bins]
    acc: Vec<Complex<f32>>,
    /// [input][n] time-domain FFT input.
    time_in: Vec<f32>,
    /// [output][n] inverse output.
    time_out: Vec<f32>,
    counter: usize,
    block_index: u64,
}

#[cfg(not(upmix512))]
impl Stage {
    fn new(
        block: usize,
        offset: usize,
        partitions: usize,
        planner: &mut RealFftPlanner<f32>,
    ) -> Stage {
        let n = 2 * block;
        let bins = block + 1;
        let fwd = planner.plan_fft_forward(n);
        let inv = planner.plan_fft_inverse(n);
        let scratch_fwd = vec![Complex::new(0.0, 0.0); fwd.get_scratch_len()];
        let scratch_inv = vec![Complex::new(0.0, 0.0); inv.get_scratch_len()];
        let depth = partitions + 1;
        Stage {
            block,
            offset,
            partitions,
            bins,
            n,
            fwd,
            inv,
            scratch_fwd,
            scratch_inv,
            ir_spec: vec![Complex::new(0.0, 0.0); PATHS * partitions * bins],
            active_idx: Vec::new(),
            active_off: [0; PATHS + 1],
            in_spec: vec![Complex::new(0.0, 0.0); SPK * depth * bins],
            depth,
            acc: vec![Complex::new(0.0, 0.0); 2 * bins],
            time_in: vec![0.0; SPK * n],
            time_out: vec![0.0; 2 * n],
            counter: 0,
            block_index: 0,
        }
    }

    fn reset(&mut self) {
        for v in self.in_spec.iter_mut() {
            *v = Complex::new(0.0, 0.0);
        }
        self.counter = 0;
        self.block_index = 0;
    }

    /// Silence fast path (see LadderConvolver::on_chunk): zero-fill the
    /// current FDL slot for every input and advance the block counter
    /// exactly as run() would, minus the transforms.
    fn skip_run(&mut self) {
        let slot = (self.block_index % self.depth as u64) as usize;
        for s in 0..SPK {
            let dst = (s * self.depth + slot) * self.bins;
            for v in &mut self.in_spec[dst..dst + self.bins] {
                *v = Complex::new(0.0, 0.0);
            }
        }
        self.counter = 0;
        self.block_index += 1;
    }

    #[allow(clippy::too_many_arguments)]
    fn run(
        &mut self,
        hist: &[f32],
        hist_ring: usize,
        abs_end: u64,
        delay_frac: &DelayFrac,
        active_spk: &[bool; SPK],
        out_ring: &mut [f32],
    ) {
        let b = self.block;
        let n = self.n;
        let bins = self.bins;
        let mask = hist_ring as u64 - 1;
        let slot = (self.block_index % self.depth as u64) as usize;
        for s in 0..SPK {
            let dst = (s * self.depth + slot) * bins;
            if !active_spk[s] {
                for v in &mut self.in_spec[dst..dst + bins] {
                    *v = Complex::new(0.0, 0.0);
                }
                continue;
            }
            let (delay, frac) = delay_frac[s];
            let end = abs_end as i64 - delay as i64;
            let base = s * hist_ring;
            let start = end - n as i64;
            let tdst = &mut self.time_in[s * n..(s + 1) * n];
            if frac > 0.0 {
                for j in 0..n {
                    let t = start + j as i64;
                    let v0 = hist[base + ((t as u64) & mask) as usize];
                    let v1 = hist[base + (((t - 1) as u64) & mask) as usize];
                    tdst[j] = v0 * (1.0 - frac) + v1 * frac;
                }
            } else {
                let sidx = ((start as u64) & mask) as usize;
                let first = n.min(hist_ring - sidx);
                tdst[..first].copy_from_slice(&hist[base + sidx..base + sidx + first]);
                if first < n {
                    tdst[first..n].copy_from_slice(&hist[base..base + (n - first)]);
                }
            }
            let Stage {
                fwd,
                scratch_fwd,
                in_spec,
                time_in,
                ..
            } = self;
            let input = &mut time_in[s * n..(s + 1) * n];
            let _ = fwd.process_with_scratch(
                input,
                &mut in_spec[dst..dst + bins],
                scratch_fwd,
            );
        }
        let scale = 1.0 / n as f32;
        let seg_start = (self.block_index as usize) * b + self.offset;
        for ear in 0..2 {
            let acc = &mut self.acc[ear * bins..(ear + 1) * bins];
            acc.fill(Complex::new(0.0, 0.0));
            let acc_f32: &mut [f32] = unsafe {
                std::slice::from_raw_parts_mut(acc.as_mut_ptr() as *mut f32, 2 * bins)
            };
            for s in 0..SPK {
                if !active_spk[s] {
                    continue;
                }
                let path = s * 2 + ear;
                for &part in &self.active_idx[self.active_off[path]..self.active_off[path + 1]] {
                    let part = part as usize;
                    let xslot =
                        ((self.block_index + self.depth as u64 - part as u64) % self.depth as u64) as usize;
                    let xoff = (s * self.depth + xslot) * bins;
                    let hoff = (path * self.partitions + part) * bins;
                    let (x_f32, h_f32) = unsafe {
                        (
                            std::slice::from_raw_parts(
                                self.in_spec[xoff..].as_ptr() as *const f32, 2 * bins),
                            std::slice::from_raw_parts(
                                self.ir_spec[hoff..].as_ptr() as *const f32, 2 * bins),
                        )
                    };
                    mac_complex(acc_f32, x_f32, h_f32);
                }
            }
            acc[0].im = 0.0;
            acc[bins - 1].im = 0.0;
            let Stage {
                inv,
                scratch_inv,
                acc,
                time_out,
                ..
            } = self;
            let _ = inv.process_with_scratch(
                &mut acc[ear * bins..(ear + 1) * bins],
                &mut time_out[ear * n..(ear + 1) * n],
                scratch_inv,
            );
            let tsrc = &self.time_out[ear * n + b..ear * n + n];
            for j in 0..b {
                let idx = (seg_start + j) & (RING_OUT - 1);
                out_ring[ear * RING_OUT + idx] += tsrc[j] * scale;
            }
        }
        self.counter = 0;
        self.block_index += 1;
    }
}

/// Stage ladder for zero added latency: (block=PART, offset=0) head stage
/// covering [0, 4*PART), then briq-style doubling stages
/// (offset=2*block, range width 2*block) up to MAX_BLOCK, then a final
/// MAX_BLOCK stage for the remainder.
#[cfg(not(upmix512))]
fn build_ladder(taps: usize) -> Vec<(usize, usize, usize)> {
    let mut ladder = Vec::new();
    let first_end = (4 * PART).min(taps);
    ladder.push((PART, 0, first_end.div_ceil(PART)));
    let mut block = PART;
    while block < MAX_BLOCK {
        block *= 2;
        let offset = 2 * block;
        if offset >= taps {
            break;
        }
        let end = (4 * block).min(taps);
        ladder.push((block, offset, (end - offset).div_ceil(block)));
    }
    let offset = 2 * MAX_BLOCK;
    if taps > offset {
        ladder.push((MAX_BLOCK, offset, (taps - offset).div_ceil(MAX_BLOCK)));
    }
    ladder
}

#[cfg(not(upmix512))]
pub struct LadderConvolver {
    stages: Vec<Stage>,
    out_ring: Vec<f32>,
    read_total: u64,
    pub taps: usize,
    max_window: usize,
}

#[cfg(not(upmix512))]
impl LadderConvolver {
    pub fn new() -> Self {
        LadderConvolver {
            stages: Vec::new(),
            out_ring: vec![0.0; 2 * RING_OUT],
            read_total: 0,
            taps: 0,
            max_window: 2 * PART,
        }
    }

    pub fn required_hist_ring(&self) -> usize {
        hist_ring_for(self.max_window)
    }

    pub fn reset_streams(&mut self) {
        for st in self.stages.iter_mut() {
            st.reset();
        }
        for v in self.out_ring.iter_mut() {
            *v = 0.0;
        }
        self.read_total = 0;
    }

    pub fn load(&mut self, ir: &[f32], taps: usize) {
        let taps = taps.max(1);
        let sample = |path: usize, k: usize| -> f32 {
            let idx = path * taps + k;
            if idx < ir.len() { ir[idx] } else { 0.0 }
        };
        let thr = global_peak(ir, taps) * 3.1623e-5;
        let mut planner = RealFftPlanner::<f32>::new();
        let ladder = build_ladder(taps);
        let mut stages: Vec<Stage> = Vec::with_capacity(ladder.len());
        let mut max_window = 0usize;
        for (block, offset, partitions) in ladder {
            let mut st = Stage::new(block, offset, partitions, &mut planner);
            max_window = max_window.max(st.n);
            st.active_off[0] = 0;
            for path in 0..PATHS {
                for part in 0..partitions {
                    let tap0 = offset + part * block;
                    let avail = (taps - tap0).min(block);
                    let active = if tap0 == 0 && part == 0 {
                        true
                    } else {
                        let mut mx = 0.0f32;
                        for i in 0..avail {
                            let a = sample(path, tap0 + i).abs();
                            if a > mx { mx = a; }
                        }
                        mx > thr
                    };
                    if active {
                        st.active_idx.push(part as u32);
                    }
                }
                st.active_off[path + 1] = st.active_idx.len();
            }
            // Spectra for active partitions only (inactive stay zero and
            // are skipped by the MAC lists anyway).
            for path in 0..PATHS {
                for &part in &st.active_idx[st.active_off[path]..st.active_off[path + 1]] {
                    let part = part as usize;
                    let tap0 = offset + part * block;
                    let avail = (taps - tap0).min(block);
                    let mut time = vec![0.0f32; st.n];
                    for i in 0..avail {
                        time[i] = sample(path, tap0 + i);
                    }
                    let dst = (path * partitions + part) * st.bins;
                    let _ = st.fwd.process_with_scratch(
                        &mut time,
                        &mut st.ir_spec[dst..dst + st.bins],
                        &mut st.scratch_fwd,
                    );
                }
            }
            stages.push(st);
        }
        self.stages = stages;
        self.taps = taps;
        self.max_window = max_window;
        self.reset_streams();
    }

    pub fn on_chunk(
        &mut self,
        hist: &[f32],
        hist_ring: usize,
        abs_end: u64,
        delay_frac: &DelayFrac,
        active_spk: &[bool; SPK],
        delayed_silence: u64,
    ) {
        let chunk = PART as u64; // frontend feeds in PART-sized chunks
        let LadderConvolver {
            stages, out_ring, ..
        } = self;
        for st in stages.iter_mut() {
            st.counter += chunk as usize;
            if st.counter >= st.block {
                // Retained windows cover the last (depth + 1) blocks; once
                // the delayed silent run covers that span, skip the run.
                let needed = (st.depth as u64 + 1) * st.block as u64;
                if delayed_silence >= needed {
                    st.skip_run();
                } else {
                    st.run(hist, hist_ring, abs_end, delay_frac, active_spk, out_ring);
                }
            }
        }
    }

    pub fn drain_raw(
        &mut self,
        out_l: &mut [f32],
        out_r: &mut [f32],
        max_n: usize,
        abs_written: u64,
    ) -> (usize, u64) {
        drain_ring(&mut self.out_ring, &mut self.read_total, out_l, out_r, max_n, abs_written)
    }
}

#[cfg(not(upmix512))]
pub type Convolver = LadderConvolver;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mac_matches_scalar() {
        let mut acc = vec![0.0f32; 16];
        let x: Vec<f32> = (0..16).map(|i| i as f32 * 0.25 - 1.0).collect();
        let h: Vec<f32> = (0..16).map(|i| 1.0 - i as f32 * 0.125).collect();
        let mut expect = vec![0.0f32; 16];
        for b in 0..8 {
            expect[2 * b] = x[2 * b] * h[2 * b] - x[2 * b + 1] * h[2 * b + 1];
            expect[2 * b + 1] = x[2 * b] * h[2 * b + 1] + x[2 * b + 1] * h[2 * b];
        }
        mac_complex(&mut acc, &x, &h);
        for i in 0..16 {
            assert!((acc[i] - expect[i]).abs() < 1e-6, "{i}: {} vs {}", acc[i], expect[i]);
        }
    }

    #[test]
    fn impulse_stream_through_engine() {
        // Path (spk0, ear0) IR = delta 0.5 at tap 5. Feed an impulse at
        // abs sample 0 in 128-sample chunks; the drained output must peak
        // at 5 + LATENCY with value 0.5 and ~zero elsewhere in the block.
        let taps = 1024;
        let mut ir = vec![0.0f32; PATHS * taps];
        ir[5] = 0.5; // path 0
        let mut c = Convolver::new();
        c.load(&ir, taps);
        let ring = c.required_hist_ring();
        let mut hist = vec![0.0f32; SPK * ring];
        hist[0] = 1.0; // speaker 0 row, abs sample 0
        let delays: DelayFrac = [(0, 0.0); SPK];
        let mut active = [false; SPK];
        active[0] = true;
        let total = 2048u64;
        let mut end = 0u64;
        while end < total {
            end += 128;
            c.on_chunk(&hist, ring, end, &delays, &active, 0);
        }
        let mut out_l = vec![0.0f32; 2048];
        let mut out_r = vec![0.0f32; 2048];
        let (n, _start) = c.drain_raw(&mut out_l, &mut out_r, 2048, total);
        assert_eq!(n, total as usize);
        let peak = 5;
        assert!((out_l[peak] - 0.5).abs() < 1e-5, "peak sample {} = {}", peak, out_l[peak]);
        let leak = out_l[..PART]
            .iter()
            .enumerate()
            .filter(|(i, _)| *i != 5)
            .map(|(_, v)| v.abs())
            .fold(0.0f32, f32::max);
        assert!(leak < 1e-5, "leak {leak}");
        let leak_r = out_r.iter().map(|v| v.abs()).fold(0.0f32, f32::max);
        assert!(leak_r < 1e-5, "right leak {leak_r}");
    }

    #[cfg(not(upmix512))]
    #[test]
    fn ladder_tap600_impulse() {
        // Delta at tap 600 lives in stage (256, offset 512) partition 0
        // (local tap 88): impulse at abs 0 must peak at output 600.
        let taps = 1024;
        let mut ir = vec![0.0f32; PATHS * taps];
        ir[600] = 0.5;
        let mut c = Convolver::new();
        c.load(&ir, taps);
        let ring = c.required_hist_ring();
        let mut hist = vec![0.0f32; SPK * ring];
        hist[0] = 1.0;
        let delays: DelayFrac = [(0, 0.0); SPK];
        let mut active = [false; SPK];
        active[0] = true;
        let total = 2048u64;
        let mut end = 0u64;
        while end < total {
            end += 128;
            c.on_chunk(&hist, ring, end, &delays, &active, 0);
        }
        let mut out_l = vec![0.0f32; 2048];
        let mut out_r = vec![0.0f32; 2048];
        let _ = c.drain_raw(&mut out_l, &mut out_r, 2048, total);
        assert!((out_l[600] - 0.5).abs() < 1e-5, "tap600 sample = {}", out_l[600]);
        let leak = out_l.iter().enumerate().filter(|(i, _)| *i != 600).map(|(_, v)| v.abs()).fold(0.0f32, f32::max);
        assert!(leak < 1e-5, "leak {leak}");
    }

    #[cfg(not(upmix512))]
    #[test]
    fn ladder_multi_tap_impulse() {
        // Deltas across stage0 partitions (5, 200, 400) and stage1
        // partitions (600, 900) on path 0: all must land exactly.
        let taps = 1024;
        let mut ir = vec![0.0f32; PATHS * taps];
        let cases = [(5usize, 0.5f32), (200, 0.25), (400, -0.125), (600, 0.0625), (900, 0.03125)];
        for (tap, v) in cases {
            ir[tap] = v;
        }
        let mut c = Convolver::new();
        c.load(&ir, taps);
        let ring = c.required_hist_ring();
        let mut hist = vec![0.0f32; SPK * ring];
        hist[0] = 1.0;
        let delays: DelayFrac = [(0, 0.0); SPK];
        let mut active = [false; SPK];
        active[0] = true;
        let total = 2048u64;
        let mut end = 0u64;
        while end < total {
            end += 128;
            c.on_chunk(&hist, ring, end, &delays, &active, 0);
        }
        let mut out_l = vec![0.0f32; 2048];
        let mut out_r = vec![0.0f32; 2048];
        let _ = c.drain_raw(&mut out_l, &mut out_r, 2048, total);
        for (tap, v) in cases {
            assert!((out_l[tap] - v).abs() < 1e-5, "tap {tap}: got {} want {v}", out_l[tap]);
        }
        let leak = out_l
            .iter()
            .enumerate()
            .filter(|(i, _)| !cases.iter().any(|(t, _)| t == i))
            .map(|(_, v)| v.abs())
            .fold(0.0f32, f32::max);
        assert!(leak < 1e-5, "leak {leak}");
    }

    /// Silence fast path: an impulse after a long silent gap (long enough
    /// for every stage's retained spectra to be zero-skipped, with the
    /// chunk-granular delayed-silence counter the Engine maintains) must
    /// reproduce the first impulse's response. Bound is the suite's 1e-5
    /// leak tolerance (skipped zero spectra vs transformed zero windows
    /// differ only by FFT roundoff, observed ~1e-8).
    fn run_two_impulses(taps: usize, gap: u64) -> Vec<Vec<f32>> {
        let mut ir = vec![0.0f32; PATHS * taps];
        for (tap, v) in [(5usize, 0.5f32), (200, 0.25), (600, -0.125), (1500, 0.0625), (3000, 0.03125)] {
            if tap < taps { ir[tap] = v; } // path 0
        }
        if taps > 1000 { ir[taps * 1 + 1000] = -0.4; } // path 1 (spk0, ear1)
        let mut c = Convolver::new();
        c.load(&ir, taps);
        let ring = c.required_hist_ring();
        let mut hist = vec![0.0f32; SPK * ring];
        let delays: DelayFrac = [(0, 0.0); SPK];
        let mut active = [false; SPK];
        active[0] = true;
        let total = gap + taps as u64 + 2048;
        let mut end = 0u64;
        let mut silence: u64 = 0;
        while end < total {
            // Write impulses incrementally (hist ring wraps).
            for pos in [0u64, gap] {
                if pos == end {
                    hist[(pos as usize) & (ring - 1)] = 1.0;
                }
            }
            let chunk_has = end == 0 || end == gap;
            end += 128;
            silence = if chunk_has { 0 } else { silence + 128 };
            c.on_chunk(&hist, ring, end, &delays, &active, silence);
        }
        let mut out_l = vec![0.0f32; total as usize];
        let mut out_r = vec![0.0f32; total as usize];
        let (n, _s) = c.drain_raw(&mut out_l, &mut out_r, total as usize, total);
        assert_eq!(n, total as usize);
        vec![out_l, out_r]
    }

    #[test]
    fn silence_gap_preserves_response() {
        let gap = 16384u64;
        let taps = 8192usize;
        let out = run_two_impulses(taps, gap);
        let mut worst = 0.0f32;
        for i in 0..(taps + 2048) {
            for ch in 0..2 {
                let d = (out[ch][gap as usize + i] - out[ch][i]).abs();
                if d > worst { worst = d; }
            }
        }
        assert!(worst < 1e-5, "worst diff {worst}");
        // Sanity: the response itself is nontrivial (deltas landed).
        let peak = out[0][..taps].iter().map(|v| v.abs()).fold(0.0f32, f32::max);
        assert!(peak > 0.4, "peak {peak}");
    }

    #[cfg(not(upmix512))]
    #[test]
    fn ladder_shape() {
        let l = build_ladder(26424);
        assert_eq!(l[0], (128, 0, 4));
        assert_eq!(l[1], (256, 512, 2));
        assert_eq!(l[2], (512, 1024, 2));
        let last = *l.last().unwrap();
        assert_eq!(last.0, MAX_BLOCK);
        assert_eq!(last.1, 2 * MAX_BLOCK);
        let small = build_ladder(100);
        assert_eq!(small, vec![(128, 0, 1)]);
    }
}
