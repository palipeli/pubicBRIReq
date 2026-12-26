//! Multi-resolution uniformly-partitioned overlap-save convolver.
//!
//! Mirrors the upstream EffeTune convolution semantics:
//! - a direct time-domain head of 128 taps when the requested latency is 0
//!   (zero-latency mode), otherwise the first FFT stage starts at tap 0;
//! - a geometric stage ladder (block sizes doubling up to 4096) whose OLA
//!   outputs are written into an output ring at `block_start + offset + latency`,
//!   so the drain pointer always reads already-computed positions;
//! - IR topology paths (input -> output, IR channel) chosen by the caller.
//!
//! All storage is allocated at load time; `process_frame` never allocates.

use realfft::{ComplexToReal, RealFftPlanner, RealToComplex};
use rustfft::num_complex::Complex;
use std::sync::Arc;
use wide::f32x4;

pub const DIRECT_HEAD: usize = 128;
pub const MAX_BLOCK: usize = 4096;
pub const RING_IN: usize = 16384;
pub const RING_OUT: usize = 32768;

#[derive(Clone, Copy)]
pub struct Path {
    pub input: usize,
    pub output: usize,
    pub ir_channel: usize,
}

/// Bins multiplied per pass: the sums of one pass stay in the L1 cache.
const TILE: usize = 128;

/// `acc = sum of x * h` over all `terms` (offsets of their first bin in the
/// spectra `x` and `h`). The products of each bin are summed as they come,
/// [xr*hr, xi*hi] and [xr*hi, xi*hr], and combined into real and imaginary part
/// only once at the end, which halves the work of complex multiply-adds.
macro_rules! multiply_sum {
    ($name:ident, $madd:ident $(, $feature:meta)?) => {
        #[cfg(all(target_arch = "wasm32", target_feature = "simd128"))]
        $(#[$feature])?
        fn $name(acc: &mut [Complex<f32>], x: &[Complex<f32>], h: &[Complex<f32>], terms: &[(usize, usize)]) {
            use core::arch::wasm32::*;
            #[inline(always)]
            fn plain(a: v128, b: v128, c: v128) -> v128 {
                f32x4_add(f32x4_mul(a, b), c)
            }
            #[allow(unused_imports)]
            use f32x4_relaxed_madd as relaxed;
            let bins = acc.len();
            let even = bins & !1;
            for &(xo, ho) in terms {
                assert!(xo + bins <= x.len() && ho + bins <= h.len());
            }
            let mut start = 0;
            while start < even {
                let pairs = (even - start).min(TILE) / 2;
                let mut p = [f32x4_splat(0.0); TILE / 2];
                let mut q = [f32x4_splat(0.0); TILE / 2];
                let mut two = terms.chunks_exact(2);
                // SAFETY: `start + 2 * pairs <= bins`, and every term has `bins` bins.
                unsafe {
                    for t in &mut two {
                        let xa = x.as_ptr().add(t[0].0 + start) as *const v128;
                        let ha = h.as_ptr().add(t[0].1 + start) as *const v128;
                        let xb = x.as_ptr().add(t[1].0 + start) as *const v128;
                        let hb = h.as_ptr().add(t[1].1 + start) as *const v128;
                        for i in 0..pairs {
                            let (xv, hv) = (v128_load(xa.add(i)), v128_load(ha.add(i)));
                            let (yv, gv) = (v128_load(xb.add(i)), v128_load(hb.add(i)));
                            p[i] = $madd(yv, gv, $madd(xv, hv, p[i]));
                            let (hs, gs) = (i32x4_shuffle::<1, 0, 3, 2>(hv, hv), i32x4_shuffle::<1, 0, 3, 2>(gv, gv));
                            q[i] = $madd(yv, gs, $madd(xv, hs, q[i]));
                        }
                    }
                    for t in two.remainder() {
                        let xa = x.as_ptr().add(t.0 + start) as *const v128;
                        let ha = h.as_ptr().add(t.1 + start) as *const v128;
                        for i in 0..pairs {
                            let (xv, hv) = (v128_load(xa.add(i)), v128_load(ha.add(i)));
                            p[i] = $madd(xv, hv, p[i]);
                            q[i] = $madd(xv, i32x4_shuffle::<1, 0, 3, 2>(hv, hv), q[i]);
                        }
                    }
                    let out = acc.as_mut_ptr().add(start) as *mut v128;
                    for i in 0..pairs {
                        let re = f32x4_sub(i32x4_shuffle::<0, 2, 4, 6>(p[i], q[i]), i32x4_shuffle::<1, 3, 5, 7>(p[i], q[i]));
                        let im = f32x4_add(i32x4_shuffle::<0, 2, 4, 6>(p[i], q[i]), i32x4_shuffle::<1, 3, 5, 7>(p[i], q[i]));
                        // re[0..2] = real parts, im[2..4] = imaginary parts.
                        v128_store(out.add(i), i32x4_shuffle::<0, 6, 1, 7>(re, im));
                    }
                }
                start += 2 * pairs;
            }
            for i in even..bins {
                acc[i] = terms.iter().map(|&(xo, ho)| x[xo + i] * h[ho + i]).sum();
            }
        }
    };
}
multiply_sum!(multiply_sum_plain, plain);
multiply_sum!(multiply_sum_relaxed, relaxed, target_feature(enable = "relaxed-simd"));

fn multiply_sum(acc: &mut [Complex<f32>], x: &[Complex<f32>], h: &[Complex<f32>], terms: &[(usize, usize)]) {
    #[cfg(all(target_arch = "wasm32", target_feature = "simd128"))]
    {
        if crate::relaxed_enabled() {
            unsafe { multiply_sum_relaxed(acc, x, h, terms) }
        } else {
            multiply_sum_plain(acc, x, h, terms)
        }
    }
    #[cfg(not(all(target_arch = "wasm32", target_feature = "simd128")))]
    for (i, a) in acc.iter_mut().enumerate() {
        *a = terms.iter().map(|&(xo, ho)| x[xo + i] * h[ho + i]).sum();
    }
}

struct Stage {
    block: usize,
    offset: usize,
    partitions: usize,
    bins: usize,
    n: usize,
    fwd: Arc<dyn RealToComplex<f32>>,
    inv: Arc<dyn ComplexToReal<f32>>,
    /// [ir_channels][partitions][bins]
    ir_spec: Vec<Complex<f32>>,
    /// [inputs][partitions + 1][bins] ring of input spectra
    in_spec: Vec<Complex<f32>>,
    depth: usize,
    /// [bins]
    acc: Vec<Complex<f32>>,
    /// Products of one output: at most every path times every partition.
    terms: Vec<(usize, usize)>,
    /// [inputs][n] time-domain FFT input
    time_in: Vec<f32>,
    /// [n] inverse output
    time_out: Vec<f32>,
    scratch_fwd: Vec<Complex<f32>>,
    scratch_inv: Vec<Complex<f32>>,
    counter: usize,
    block_index: u64,
}

impl Stage {
    #[allow(clippy::too_many_arguments)]
    fn new(
        block: usize,
        offset: usize,
        partitions: usize,
        ir_channels: usize,
        inputs: usize,
        paths: usize,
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
            ir_spec: vec![Complex::new(0.0, 0.0); ir_channels * partitions * bins],
            in_spec: vec![Complex::new(0.0, 0.0); inputs * depth * bins],
            depth,
            acc: vec![Complex::new(0.0, 0.0); bins],
            terms: Vec::with_capacity(paths * partitions),
            time_in: vec![0.0; inputs * n],
            time_out: vec![0.0; n],
            scratch_fwd,
            scratch_inv,
            counter: 0,
            block_index: 0,
        }
    }

    fn reset(&mut self) {
        self.in_spec.fill(Complex::new(0.0, 0.0));
        self.acc.fill(Complex::new(0.0, 0.0));
        self.counter = 0;
        self.block_index = 0;
    }

    /// Silence fast path: every retained input spectrum is known zero (the
    /// caller guarantees `silent_run >= (partitions + 2) * block`, so all
    /// retained windows lie inside the silent run), hence the MAC/inverse
    /// would produce exactly zero. Zero-fill the current slot (the FFT of a
    /// zero window) instead of transforming, and advance the block counter
    /// so slot rotation and ring-write positions stay aligned.
    fn skip_run(&mut self, inputs: usize) {
        let slot = (self.block_index as usize) % self.depth;
        for i in 0..inputs {
            let off = (i * self.depth + slot) * self.bins;
            self.in_spec[off..off + self.bins].fill(Complex::new(0.0, 0.0));
        }
        self.block_index += 1;
    }

    /// Processes one block of `block` new input samples.
    /// `hist` holds the last RING_IN input samples per input channel (ring, mask RING_IN-1),
    /// `end` is the number of samples received so far, `out` is the output ring.
    #[allow(clippy::too_many_arguments)]
    fn run(
        &mut self,
        hist: &[Vec<f32>],
        end: u64,
        out: &mut [Vec<f32>],
        latency: usize,
        paths: &[Path],
        inputs: usize,
        outputs: usize,
    ) {
        let b = self.block;
        let n = self.n;
        let bins = self.bins;
        // Gather the last n input samples and transform.
        for i in 0..inputs {
            let src = &hist[i];
            let dst = &mut self.time_in[i * n..(i + 1) * n];
            let from = (end.wrapping_sub(n as u64) as usize) & (RING_IN - 1);
            let head = n.min(RING_IN - from);
            dst[..head].copy_from_slice(&src[from..from + head]);
            dst[head..].copy_from_slice(&src[..n - head]);
            let slot = (self.block_index as usize) % self.depth;
            let _ = self.fwd.process_with_scratch(
                dst,
                &mut self.in_spec[(i * self.depth + slot) * bins..][..bins],
                &mut self.scratch_fwd,
            );
        }
        let start = ((self.block_index as usize) * b + self.offset + latency) & (RING_OUT - 1);
        let scale = 1.0 / n as f32;
        for (o, out) in out.iter_mut().enumerate().take(outputs) {
            self.terms.clear();
            for path in paths.iter().filter(|p| p.output == o) {
                for p in 0..self.partitions {
                    let slot = ((self.block_index + self.depth as u64 - p as u64)
                        % self.depth as u64) as usize;
                    self.terms.push((
                        (path.input * self.depth + slot) * bins,
                        (path.ir_channel * self.partitions + p) * bins,
                    ));
                }
            }
            multiply_sum(&mut self.acc, &self.in_spec, &self.ir_spec, &self.terms);
            self.acc[0].im = 0.0;
            self.acc[bins - 1].im = 0.0;
            let _ = self.inv.process_with_scratch(&mut self.acc, &mut self.time_out, &mut self.scratch_inv);
            let head = b.min(RING_OUT - start);
            let (first, wrapped) = self.time_out[b..].split_at(head);
            for (d, v) in out[start..start + head].iter_mut().zip(first) {
                *d += v * scale;
            }
            for (d, v) in out.iter_mut().zip(wrapped) {
                *d += v * scale;
            }
        }
        self.block_index += 1;
    }
}

pub struct Convolver {
    inputs: usize,
    outputs: usize,
    ir_channels: usize,
    ir_frames: usize,
    latency: usize,
    paths: Vec<Path>,
    stages: Vec<Stage>,
    /// [inputs][RING_IN] input history ring
    hist: Vec<Vec<f32>>,
    /// [outputs][RING_OUT] output accumulation ring
    ring: Vec<Vec<f32>>,
    /// [ir_channels][DIRECT_HEAD] head taps (latency 0 only)
    head_taps: Vec<f32>,
    /// [inputs][2 * DIRECT_HEAD] head input history (written twice so the
    /// most recent DIRECT_HEAD samples are always contiguous)
    head_hist: Vec<f32>,
    head_pos: usize,
    pos: u64,
    /// Consecutive all-zero input frames up to and including the current
    /// one (saturating). Drives the silence fast paths in `process_frame`.
    silent_run: u64,
}

impl Convolver {
    pub fn new(
        ir_channels: usize,
        ir_frames: usize,
        latency: usize,
        inputs: usize,
        outputs: usize,
        paths: Vec<Path>,
    ) -> Convolver {
        let mut planner = RealFftPlanner::<f32>::new();
        let stages = build_ladder(ir_frames, latency)
            .into_iter()
            .map(|(b, o, p)| Stage::new(b, o, p, ir_channels, inputs, paths.len(), &mut planner))
            .collect();
        Convolver {
            inputs,
            outputs,
            ir_channels,
            ir_frames,
            latency,
            paths,
            stages,
            hist: vec![vec![0.0; RING_IN]; inputs],
            ring: vec![vec![0.0; RING_OUT]; outputs],
            head_taps: vec![0.0; ir_channels * DIRECT_HEAD],
            head_hist: vec![0.0; inputs * 2 * DIRECT_HEAD],
            head_pos: 0,
            pos: 0,
            silent_run: 0,
        }
    }

    /// Builds the IR spectra from channel-major IR data. `ir` is
    /// [ir_channels][ir_frames].
    pub fn load_ir(&mut self, ir: &[f32]) {
        for stage in &mut self.stages {
            for c in 0..self.ir_channels {
                for p in 0..stage.partitions {
                    let tap0 = stage.offset + p * stage.block;
                    if tap0 >= self.ir_frames {
                        continue;
                    }
                    let taps = (self.ir_frames - tap0).min(stage.block);
                    let mut time = vec![0.0f32; stage.n];
                    for k in 0..taps {
                        time[k] = ir[c * self.ir_frames + tap0 + k];
                    }
                    let dst = (c * stage.partitions + p) * stage.bins;
                    let (spec, scratch) = (&mut stage.ir_spec, &mut stage.scratch_fwd);
                    let _ = stage
                        .fwd
                        .process_with_scratch(&mut time, &mut spec[dst..dst + stage.bins], scratch);
                }
            }
        }
        // Stored reversed: the head history window is contiguous oldest->newest,
        // so taps_rev[k] = h[DIRECT_HEAD-1-k] lines up with window[k].
        for c in 0..self.ir_channels {
            for k in 0..DIRECT_HEAD {
                let tap = DIRECT_HEAD - 1 - k;
                self.head_taps[c * DIRECT_HEAD + k] =
                    if tap < self.ir_frames { ir[c * self.ir_frames + tap] } else { 0.0 };
            }
        }
    }

    pub fn head_tap(&self, index: usize) -> f32 {
        self.head_taps[index]
    }

    pub fn path_count(&self) -> usize {
        self.paths.len()
    }

    pub fn stage_count(&self) -> usize {
        self.stages.len()
    }

    pub fn pos(&self) -> u64 {
        self.pos
    }

    /// Conservative span (frames) after which every retained spectrum, ring
    /// slot and scheduled output block is flushed by an all-zero input run:
    /// the IR tail itself, plus the widest stage's retained-window span
    /// (`(partitions + 2) * block`, cf. `skip_run`), plus latency. The extra
    /// IR-length term covers output blocks scheduled ahead by stage runs
    /// that started before the silent run. Used by the engine-level
    /// silence bypass in lib.rs; overestimating only delays the bypass.
    pub fn tail_frames(&self) -> u64 {
        let stage_span = self
            .stages
            .iter()
            .map(|s| (s.partitions as u64 + 2) * s.block as u64)
            .max()
            .unwrap_or(0);
        2 * self.ir_frames as u64 + stage_span + self.latency as u64
    }

    pub fn reset(&mut self) {
        for h in &mut self.hist {
            h.fill(0.0);
        }
        for r in &mut self.ring {
            r.fill(0.0);
        }
        for s in &mut self.stages {
            s.reset();
        }
        self.head_hist.fill(0.0);
        self.head_pos = 0;
        self.pos = 0;
        self.silent_run = 0;
    }

    /// One frame, for tests.
    #[cfg(test)]
    pub fn process_frame(&mut self, input: &[f32], out: &mut [f32]) {
        let [mut l, mut r] = [[0.0f32], [0.0f32]];
        self.process_block([&input[..1], &input[1..2]], [&mut l, &mut r]);
        (out[0], out[1]) = (l[0], r[0]);
    }

    /// Convolves a block of any length, two channels in and out. Runs in spans
    /// that end where the next stage is due: a stage only writes output from the
    /// frame after its block, so within a span the output ring is complete.
    pub fn process_block(&mut self, input: [&[f32]; 2], mut output: [&mut [f32]; 2]) {
        debug_assert!(self.inputs == 2 && self.outputs == 2);
        let frames = input[0].len();
        let mut done = 0;
        while done < frames {
            let in_at = (self.pos as usize) & (RING_IN - 1);
            let out_at = (self.pos as usize) & (RING_OUT - 1);
            let span = self
                .stages
                .iter()
                .map(|s| s.block - s.counter)
                .min()
                .unwrap_or(usize::MAX)
                .min(frames - done)
                .min(RING_IN - in_at)
                .min(RING_OUT - out_at);
            let part = [&input[0][done..done + span], &input[1][done..done + span]];
            for (hist, x) in self.hist.iter_mut().zip(part) {
                hist[in_at..in_at + span].copy_from_slice(x);
            }
            // -0.0 compares equal to 0.0; NaN does not (safe).
            let quiet = (0..span).rev().take_while(|&f| part[0][f] == 0.0 && part[1][f] == 0.0).count();
            let silent_before = self.silent_run;
            self.silent_run = if quiet == span { self.silent_run + span as u64 } else { quiet as u64 };

            let [out_l, out_r] = &mut output;
            let out = [&mut out_l[done..done + span], &mut out_r[done..done + span]];
            for (ring, out) in self.ring.iter_mut().zip(out) {
                let ring = &mut ring[out_at..out_at + span];
                out.copy_from_slice(ring);
                ring.fill(0.0);
            }
            if self.latency == 0 {
                // A window that was silent before and stays so adds nothing.
                let silent = quiet == span && silent_before >= DIRECT_HEAD as u64;
                let [out_l, out_r] = &mut output;
                self.head(part, [&mut out_l[done..done + span], &mut out_r[done..done + span]], silent);
            }
            self.pos += span as u64;
            done += span;

            for stage in &mut self.stages {
                stage.counter += span;
                if stage.counter < stage.block {
                    continue;
                }
                stage.counter = 0;
                // Retained spectra cover the last (depth + 1) blocks of
                // input; once the silent run covers that span every MAC
                // term is exactly zero, so skip the transforms.
                if self.silent_run >= (stage.partitions as u64 + 2) * stage.block as u64 {
                    stage.skip_run(self.inputs);
                } else {
                    stage.run(&self.hist, self.pos, &mut self.ring, self.latency, &self.paths, self.inputs, self.outputs);
                }
            }
        }
    }

    /// Adds the direct head (zero-latency mode only).
    fn head(&mut self, input: [&[f32]; 2], output: [&mut [f32]; 2], silent: bool) {
        let [out_l, out_r] = output;
        for f in 0..input[0].len() {
            let at = self.head_pos;
            for (c, x) in input.iter().enumerate() {
                let base = c * 2 * DIRECT_HEAD;
                self.head_hist[base + at] = x[f];
                self.head_hist[base + at + DIRECT_HEAD] = x[f];
            }
            self.head_pos = (at + 1) & (DIRECT_HEAD - 1);
            if silent {
                continue;
            }
            for (o, out) in [&mut out_l[f], &mut out_r[f]].into_iter().enumerate() {
                for path in self.paths.iter().filter(|p| p.output == o) {
                    let taps = &self.head_taps[path.ir_channel * DIRECT_HEAD..][..DIRECT_HEAD];
                    let hist = &self.head_hist[path.input * 2 * DIRECT_HEAD + at + 1..][..DIRECT_HEAD];
                    *out += fir_dot(taps, hist);
                }
            }
        }
    }
}

/// 128-tap dot product using the `wide` SIMD crate (maps to wasm simd128).
/// Four independent accumulators shorten the dependency chain; the result is
/// summed lane- and accumulator-wise (float summation order only, well inside
/// the -80 dB golden gate).
#[cfg(all(target_arch = "wasm32", target_feature = "simd128"))]
#[target_feature(enable = "relaxed-simd")]
unsafe fn fir_dot_relaxed(taps: &[f32], hist: &[f32]) -> f32 {
    unsafe {
        use core::arch::wasm32::*;
        let tp = taps.as_ptr();
        let hp = hist.as_ptr();
        let mut a0 = f32x4_splat(0.0);
        let mut a1 = f32x4_splat(0.0);
        let mut a2 = f32x4_splat(0.0);
        let mut a3 = f32x4_splat(0.0);
        let mut i = 0usize;
        while i < DIRECT_HEAD {
            let t0 = v128_load(tp.add(i) as *const v128);
            let h0 = v128_load(hp.add(i) as *const v128);
            let t1 = v128_load(tp.add(i + 4) as *const v128);
            let h1 = v128_load(hp.add(i + 4) as *const v128);
            let t2 = v128_load(tp.add(i + 8) as *const v128);
            let h2 = v128_load(hp.add(i + 8) as *const v128);
            let t3 = v128_load(tp.add(i + 12) as *const v128);
            let h3 = v128_load(hp.add(i + 12) as *const v128);
            a0 = f32x4_relaxed_madd(t0, h0, a0);
            a1 = f32x4_relaxed_madd(t1, h1, a1);
            a2 = f32x4_relaxed_madd(t2, h2, a2);
            a3 = f32x4_relaxed_madd(t3, h3, a3);
            i += 16;
        }
        let acc = f32x4_add(f32x4_add(a0, a1), f32x4_add(a2, a3));
        let s = f32x4_add(acc, i32x4_shuffle::<2, 3, 0, 1>(acc, acc));
        let s = f32x4_add(s, i32x4_shuffle::<1, 0, 3, 2>(s, s));
        f32x4_extract_lane::<0>(s)
    }
}

#[inline]
fn fir_dot(taps: &[f32], hist: &[f32]) -> f32 {
    debug_assert_eq!(taps.len(), DIRECT_HEAD);
    debug_assert_eq!(hist.len(), DIRECT_HEAD);
    #[cfg(all(target_arch = "wasm32", target_feature = "simd128"))]
    if crate::relaxed_enabled() {
        return unsafe { fir_dot_relaxed(taps, hist) };
    }
    let tp = taps.as_ptr();
    let hp = hist.as_ptr();
    let mut a0 = f32x4::ZERO;
    let mut a1 = f32x4::ZERO;
    let mut a2 = f32x4::ZERO;
    let mut a3 = f32x4::ZERO;
    let mut i = 0usize;
    while i < DIRECT_HEAD {
        // DIRECT_HEAD is a multiple of 16 and both slices have that length.
        let t0 = f32x4::from_array(unsafe { *(tp.add(i) as *const [f32; 4]) });
        let h0 = f32x4::from_array(unsafe { *(hp.add(i) as *const [f32; 4]) });
        let t1 = f32x4::from_array(unsafe { *(tp.add(i + 4) as *const [f32; 4]) });
        let h1 = f32x4::from_array(unsafe { *(hp.add(i + 4) as *const [f32; 4]) });
        let t2 = f32x4::from_array(unsafe { *(tp.add(i + 8) as *const [f32; 4]) });
        let h2 = f32x4::from_array(unsafe { *(hp.add(i + 8) as *const [f32; 4]) });
        let t3 = f32x4::from_array(unsafe { *(tp.add(i + 12) as *const [f32; 4]) });
        let h3 = f32x4::from_array(unsafe { *(hp.add(i + 12) as *const [f32; 4]) });
        a0 += t0 * h0;
        a1 += t1 * h1;
        a2 += t2 * h2;
        a3 += t3 * h3;
        i += 16;
    }
    ((a0 + a1) + (a2 + a3)).reduce_add()
}

/// Stage ladder: (block, offset, partitions). A stage of block `b` can start at
/// tap `b - latency` (its output is due right after its input block), and each
/// stage covers the taps up to the next one's start. Which block sizes to use is
/// a trade: every stage costs its FFTs, every partition its multiply-adds. Picks
/// the cheapest set for this length.
pub fn build_ladder(ir_frames: usize, latency: usize) -> Vec<(usize, usize, usize)> {
    let first = latency.max(DIRECT_HEAD);
    let larger: Vec<usize> = (1..).map(|i| first << i).take_while(|&b| b <= MAX_BLOCK).collect();
    let mut best = (f64::INFINITY, Vec::new());
    for pick in 0..1u32 << larger.len() {
        let mut blocks = vec![first];
        blocks.extend(larger.iter().enumerate().filter(|(i, _)| pick >> i & 1 == 1).map(|(_, &b)| b));
        let mut ladder = Vec::new();
        for (i, &block) in blocks.iter().enumerate() {
            let offset = block - latency;
            let end = blocks.get(i + 1).map_or(ir_frames, |next| (next - latency).min(ir_frames));
            if end > offset {
                ladder.push((block, offset, (end - offset).div_ceil(block)));
            }
        }
        let cost = ladder.iter().map(|&(block, _, parts)| STAGE_COST * (2 * block).ilog2() as f64 + parts as f64).sum();
        if cost < best.0 {
            best = (cost, ladder);
        }
    }
    best.1
}

/// One stage's FFTs per frame, per log2 of their size, in units of one
/// partition's multiply-adds (measured with tests/briq-bench.mjs).
const STAGE_COST: f64 = 0.9;

#[cfg(test)]
mod tests {
    use super::*;

    fn run_impulse(ir_channels: usize, ir_frames: usize, latency: usize, taps: &[Vec<f32>]) -> Vec<Vec<f32>> {
        let paths = vec![
            Path { input: 0, output: 0, ir_channel: 0 },
            Path { input: 0, output: 1, ir_channel: 1 },
            Path { input: 1, output: 0, ir_channel: 2 },
            Path { input: 1, output: 1, ir_channel: 3 },
        ];
        let mut conv = Convolver::new(ir_channels, ir_frames, latency, 2, 2, paths);
        let mut flat = vec![0.0f32; ir_channels * ir_frames];
        for c in 0..ir_channels {
            for (k, v) in taps.get(c).map(|t| t.iter().enumerate()).into_iter().flatten() {
                if k < ir_frames {
                    flat[c * ir_frames + k] = *v;
                }
            }
        }
        conv.load_ir(&flat);
        let n = 16384;
        let mut out = vec![vec![0.0f32; n]; 2];
        for i in 0..n {
            let input = [if i == 0 { 1.0 } else { 0.0 }, 0.0];
            let mut o = [0.0f32; 2];
            conv.process_frame(&input, &mut o);
            out[0][i] = o[0];
            out[1][i] = o[1];
        }
        out
    }

    #[test]
    fn delta_ir_zero_latency_head() {
        let taps = vec![vec![1.0f32], vec![], vec![], vec![]];
        let out = run_impulse(4, 1, 0, &taps);
        assert_eq!(out[0][0], 1.0);
        assert_eq!(out[0][1], 0.0);
        assert_eq!(out[1][0], 0.0);
    }

    #[test]
    fn delayed_tap_fft_stage() {
        // Tap at 200 lands in the first FFT stage (offset 128..512, block 128).
        let mut t = vec![0.0f32; 300];
        t[200] = 0.5;
        let taps = vec![t, vec![], vec![], vec![]];
        let out = run_impulse(4, 300, 0, &taps);
        assert!((out[0][200] - 0.5).abs() < 1e-6, "got {}", out[0][200]);
        let mut peak = 0.0f32;
        for i in 0..16384 { if i != 200 { peak = peak.max(out[0][i].abs()); } }
        assert!(peak < 1e-6, "leak {peak}");
    }

    #[test]
    fn head_tap_order() {
        // Tap at 5 must appear 5 frames after the impulse (zero latency).
        let mut t = vec![0.0f32; 300];
        t[5] = 0.75;
        let taps = vec![t, vec![], vec![], vec![]];
        let out = run_impulse(4, 300, 0, &taps);
        assert!((out[0][5] - 0.75).abs() < 1e-6, "got {}", out[0][5]);
        for i in 0..1024 {
            if i != 5 { assert!(out[0][i].abs() < 1e-6, "leak at {i}: {}", out[0][i]); }
        }
    }

    #[test]
    fn latency_shifts_output() {
        let taps = vec![vec![1.0f32], vec![], vec![], vec![]];
        let out = run_impulse(4, 1, 128, &taps);
        assert_eq!(out[0][0], 0.0);
        assert_eq!(out[0][128], 1.0);
    }

    #[test]
    fn tail_partition_long_ir() {
        // Tap at 9000 -> final 4096-block stage (offset 8192).
        let mut t = vec![0.0f32; 10000];
        t[9000] = 0.25;
        let taps = vec![t, vec![], vec![], vec![]];
        let out = run_impulse(4, 10000, 0, &taps);
        assert!((out[0][9000] - 0.25).abs() < 1e-5, "got {}", out[0][9000]);
    }

    /// Silence fast path: an impulse after a long silent gap (long enough
    /// for every stage's retained spectra to be zero-skipped) must
    /// reproduce the first impulse's response sample-for-sample (abs diff
    /// exactly 0; signed zeros may differ).
    fn run_two_impulses(ir_frames: usize, latency: usize, taps: &[Vec<f32>], gap: usize) -> Vec<Vec<f32>> {
        let paths = vec![
            Path { input: 0, output: 0, ir_channel: 0 },
            Path { input: 0, output: 1, ir_channel: 1 },
            Path { input: 1, output: 0, ir_channel: 2 },
            Path { input: 1, output: 1, ir_channel: 3 },
        ];
        let mut conv = Convolver::new(4, ir_frames, latency, 2, 2, paths);
        let mut flat = vec![0.0f32; 4 * ir_frames];
        for c in 0..4 {
            for (k, v) in taps.get(c).map(|t| t.iter().enumerate()).into_iter().flatten() {
                if k < ir_frames {
                    flat[c * ir_frames + k] = *v;
                }
            }
        }
        conv.load_ir(&flat);
        let n = gap + ir_frames + 2048;
        let mut out = vec![vec![0.0f32; n]; 2];
        for i in 0..n {
            let input = [if i == 0 || i == gap { 1.0 } else { 0.0 }, 0.0];
            let mut o = [0.0f32; 2];
            conv.process_frame(&input, &mut o);
            out[0][i] = o[0];
            out[1][i] = o[1];
        }
        out
    }

    #[test]
    fn silence_gap_preserves_response() {
        // Taps in the head, first FFT stage, and the 4096 tail stage.
        let mut t0 = vec![0.0f32; 10000];
        t0[5] = 0.75;
        t0[200] = 0.5;
        t0[9000] = 0.25;
        let mut t1 = vec![0.0f32; 10000];
        t1[3000] = -0.4;
        let taps = vec![t0, t1, vec![], vec![]];
        for latency in [0usize, 1024] {
            let gap = 22000;
            let out = run_two_impulses(10000, latency, &taps, gap);
            // Skipped zero spectra vs transformed zero windows differ only
            // by FFT roundoff (observed worst ~2.6e-8); bound at the same
            // 1e-6 the leak tests use. A stale-slot bug would be >> signal.
            let mut worst = 0.0f32;
            for i in 0..(10000 + 2048) {
                for ch in 0..2 {
                    let d = (out[ch][gap + i] - out[ch][i]).abs();
                    if d > worst { worst = d; }
                }
            }
            assert!(worst < 1e-6, "latency {latency} worst diff {worst}");
        }
    }

    #[test]
    fn ladder_shape() {
        for latency in [0, 128, 256, 512, 1024] {
            for frames in [1, 129, 600, 4096, 26424, 96000] {
                let ladder = build_ladder(frames, latency);
                // Gapless from the head to the last tap, never due too early.
                let mut next = if latency == 0 { DIRECT_HEAD } else { 0 };
                for (block, offset, partitions) in ladder {
                    assert_eq!(offset, next);
                    assert!(offset + latency >= block);
                    next = offset + partitions * block;
                }
                assert!(next >= frames);
            }
        }
        assert_eq!(build_ladder(26424, 1024), [(1024, 0, 3), (4096, 3072, 6)]);
    }
}
