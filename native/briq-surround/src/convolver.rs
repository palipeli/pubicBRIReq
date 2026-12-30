//! Partitioned overlap-save convolution over real FFTs: 8 speaker inputs
//! -> 16 paths (2 ears x 8 speakers) -> 2 ear outputs, accumulated into a
//! shared output ring that the host drains.
//!
//! A multi-resolution ladder: a head stage of PART-sized blocks, then larger
//! blocks for the later taps (`STAGES`). Every later stage starts at least two
//! of its blocks in, so its contributions land in the ring before they are
//! drained.
//! - PART=128 build: the head runs before the host drains each quantum, so no
//!   latency is added.
//! - PART=512 build: one block of latency, fewer and larger transforms.
//!
//! Per-ear spectral summation before a single inverse FFT (2 per block,
//! not 16), real FFTs throughout, SIMD complex MAC where available.
//! All allocation happens at load; the per-chunk path never allocates.
//! Per-speaker integer/fractional delays are applied in the FFT gather
//! (delayed-signal timeline), so stage output alignment is uniform.

use realfft::{ComplexToReal, RealFftPlanner, RealToComplex};
use rustfft::num_complex::Complex;
use std::sync::Arc;

use crate::multiply::multiply_sum;

pub const SPK: usize = 8;
pub const PATHS: usize = 16;

#[cfg(upmix512)]
pub const PART: usize = 512;
#[cfg(not(upmix512))]
pub const PART: usize = 128;
pub const FFTN: usize = 2 * PART;
/// Added block latency.
#[cfg(upmix512)]
pub const LATENCY: usize = PART;
#[cfg(not(upmix512))]
pub const LATENCY: usize = 0;
/// Samples per `on_chunk` call.
const CHUNK: usize = 128;
/// Holds the longest look-ahead (8192 + 4096 samples) plus the drain lag.
pub const RING_OUT: usize = 16384;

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
// Ladder engine
// ===========================================================================

const MAX_BLOCK: usize = 4096;

struct Stage {
    block: usize,
    offset: usize,
    bins: usize,
    n: usize,
    fwd: Arc<dyn RealToComplex<f32>>,
    inv: Arc<dyn ComplexToReal<f32>>,
    scratch_fwd: Vec<Complex<f32>>,
    scratch_inv: Vec<Complex<f32>>,
    /// [active partition][bins], in `active_idx` order
    ir_spec: Vec<Complex<f32>>,
    /// Flat active partition indices per path (pruning mask, compacted).
    active_idx: Vec<u32>,
    active_off: [usize; PATHS + 1],
    /// [input][depth][bins] input spectra ring; depth = partitions.
    in_spec: Vec<Complex<f32>>,
    depth: usize,
    /// Products of one ear.
    terms: Vec<(usize, usize)>,
    acc: Vec<Complex<f32>>,
    /// [n] time-domain FFT input.
    time_in: Vec<f32>,
    /// [n] inverse output.
    time_out: Vec<f32>,
    counter: usize,
    block_index: u64,
}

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
        let depth = partitions;
        Stage {
            block,
            offset,
            bins,
            n,
            fwd,
            inv,
            scratch_fwd,
            scratch_inv,
            ir_spec: Vec::new(),
            active_idx: Vec::new(),
            active_off: [0; PATHS + 1],
            in_spec: vec![Complex::new(0.0, 0.0); SPK * depth * bins],
            depth,
            terms: Vec::new(),
            acc: vec![Complex::new(0.0, 0.0); bins],
            time_in: vec![0.0; n],
            time_out: vec![0.0; n],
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

    /// Silence fast path (see Convolver::on_chunk): zero-fill the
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
            let tdst = &mut self.time_in[..n];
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
            let _ = fwd.process_with_scratch(
                time_in,
                &mut in_spec[dst..dst + bins],
                scratch_fwd,
            );
        }
        let scale = 1.0 / n as f32;
        let seg_start = (self.block_index as usize) * b + self.offset;
        for ear in 0..2 {
            self.terms.clear();
            for s in (0..SPK).filter(|&s| active_spk[s]) {
                let path = s * 2 + ear;
                for at in self.active_off[path]..self.active_off[path + 1] {
                    let part = self.active_idx[at] as u64;
                    let xslot = ((self.block_index + self.depth as u64 - part) % self.depth as u64) as usize;
                    self.terms.push(((s * self.depth + xslot) * bins, at * bins));
                }
            }
            multiply_sum(&mut self.acc, &self.in_spec, &self.ir_spec, &self.terms);
            self.acc[0].im = 0.0;
            self.acc[bins - 1].im = 0.0;
            let _ = self.inv.process_with_scratch(&mut self.acc, &mut self.time_out, &mut self.scratch_inv);
            let tsrc = &self.time_out[b..];
            let at = seg_start & (RING_OUT - 1);
            let first = b.min(RING_OUT - at);
            let ear_base = ear * RING_OUT;
            add_scaled(&mut out_ring[ear_base + at..ear_base + at + first], &tsrc[..first], scale);
            if first < b {
                add_scaled(&mut out_ring[ear_base..ear_base + (b - first)], &tsrc[first..b], scale);
            }
        }
        self.counter = 0;
        self.block_index += 1;
    }
}

#[inline]
fn add_scaled(dst: &mut [f32], src: &[f32], scale: f32) {
    let n = dst.len();
    #[cfg(all(target_arch = "wasm32", target_feature = "simd128"))]
    unsafe {
        use core::arch::wasm32::*;
        let sv = f32x4_splat(scale);
        let dp = dst.as_mut_ptr();
        let sp = src.as_ptr();
        let mut i = 0usize;
        while i + 4 <= n {
            let v = v128_load(dp.add(i) as *const v128);
            let t = v128_load(sp.add(i) as *const v128);
            v128_store(dp.add(i) as *mut v128, f32x4_add(v, f32x4_mul(t, sv)));
            i += 4;
        }
        while i < n {
            *dp.add(i) += *sp.add(i) * scale;
            i += 1;
        }
        return;
    }
    #[cfg(not(all(target_arch = "wasm32", target_feature = "simd128")))]
    for (d, &s) in dst.iter_mut().zip(&src[..n]) {
        *d += s * scale;
    }
}

/// Partition sizes and the taps where each stage starts, each at least twice
/// its block size. Transforms cost more than the products of a few partitions,
/// so blocks grow by 4 to 8 rather than doubling.
#[cfg(not(upmix512))]
const STAGES: [(usize, usize); 3] = [(PART, 0), (512, 1024), (MAX_BLOCK, 2 * MAX_BLOCK)];
#[cfg(upmix512)]
const STAGES: [(usize, usize); 2] = [(PART, 0), (MAX_BLOCK, 2 * MAX_BLOCK)];

/// The stages a response of `taps` needs: block, first tap, partitions.
fn build_ladder(taps: usize) -> Vec<(usize, usize, usize)> {
    let ends = STAGES.iter().skip(1).map(|&(_, start)| start).chain([usize::MAX]);
    STAGES
        .iter()
        .zip(ends)
        .filter(|((_, start), _)| *start < taps)
        .map(|(&(block, start), end)| (block, start, (end.min(taps) - start).div_ceil(block)))
        .collect()
}

pub struct Convolver {
    stages: Vec<Stage>,
    out_ring: Vec<f32>,
    read_total: u64,
    pub taps: usize,
    max_window: usize,
}

impl Convolver {
    pub fn new() -> Self {
        Convolver {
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
            st.ir_spec = vec![Complex::new(0.0, 0.0); st.active_idx.len() * st.bins];
            st.terms = Vec::with_capacity(st.active_idx.len());
            for path in 0..PATHS {
                for at in st.active_off[path]..st.active_off[path + 1] {
                    let tap0 = offset + st.active_idx[at] as usize * block;
                    let avail = (taps - tap0).min(block);
                    st.time_in.fill(0.0);
                    for i in 0..avail {
                        st.time_in[i] = sample(path, tap0 + i);
                    }
                    let _ = st.fwd.process_with_scratch(
                        &mut st.time_in,
                        &mut st.ir_spec[at * st.bins..][..st.bins],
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
        let chunk = CHUNK as u64;
        let Convolver {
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

#[cfg(test)]
mod tests {
    use super::*;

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
        let (mut out_l, mut out_r) = (Vec::new(), Vec::new());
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
            // Drain as the host does: the ring is shorter than the stream.
            let (mut l, mut r) = ([0.0f32; PART], [0.0f32; PART]);
            let (n, _) = c.drain_raw(&mut l, &mut r, PART, end);
            out_l.extend_from_slice(&l[..n]);
            out_r.extend_from_slice(&r[..n]);
        }
        assert_eq!(out_l.len(), total as usize);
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
        assert_eq!(l, vec![(128, 0, 8), (512, 1024, 14), (4096, 8192, 5)]);
        let small = build_ladder(100);
        assert_eq!(small, vec![(128, 0, 1)]);
    }
}
