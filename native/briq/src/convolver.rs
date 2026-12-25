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

/// Complex MAC `acc += x * h` on interleaved [re, im] f32 slices.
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
            let p = f32x4_mul(xv, hv); // [xr*hr, xi*hi, ...]
            let q = f32x4_mul(xv, hs); // [xr*hi, xi*hr, ...]
            let ps = i32x4_shuffle::<1, 0, 3, 2>(p, p);
            let qs = i32x4_shuffle::<1, 0, 3, 2>(q, q);
            let re = f32x4_sub(p, ps); // even lanes = real part
            let im = f32x4_add(q, qs); // even lanes = imag part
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
    /// [outputs][bins]
    acc: Vec<Complex<f32>>,
    /// [inputs][n] time-domain FFT input
    time_in: Vec<f32>,
    /// [outputs][n] inverse output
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
        outputs: usize,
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
            acc: vec![Complex::new(0.0, 0.0); outputs * bins],
            time_in: vec![0.0; inputs * n],
            time_out: vec![0.0; outputs * n],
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
            let base = end.wrapping_sub(n as u64);
            for j in 0..n {
                dst[j] = src[((base.wrapping_add(j as u64)) as usize) & (RING_IN - 1)];
            }
            let slot = (self.block_index as usize) % self.depth;
            let _ = self.fwd.process_with_scratch(
                dst,
                &mut self.in_spec[(i * self.depth + slot) * bins..][..bins],
                &mut self.scratch_fwd,
            );
        }
        let mask = RING_OUT - 1;
        for o in 0..outputs {
            let acc = &mut self.acc[o * bins..(o + 1) * bins];
            acc.fill(Complex::new(0.0, 0.0));
            for path in paths.iter().filter(|p| p.output == o) {
                let hbase = path.ir_channel * self.partitions * bins;
                for p in 0..self.partitions {
                    let slot = ((self.block_index + self.depth as u64 - p as u64)
                        % self.depth as u64) as usize;
                    let xoff = (path.input * self.depth + slot) * bins;
                    let hoff = hbase + p * bins;
                    let (acc_f32, x_f32, h_f32) = unsafe {
                        (
                            std::slice::from_raw_parts_mut(acc.as_mut_ptr() as *mut f32, 2 * bins),
                            std::slice::from_raw_parts(
                                self.in_spec[xoff..].as_ptr() as *const f32,
                                2 * bins,
                            ),
                            std::slice::from_raw_parts(
                                self.ir_spec[hoff..].as_ptr() as *const f32,
                                2 * bins,
                            ),
                        )
                    };
                    mac_complex(acc_f32, x_f32, h_f32);
                }
            }
            acc[0].im = 0.0;
            acc[bins - 1].im = 0.0;
            let (time_out, scratch) = (&mut self.time_out, &mut self.scratch_inv);
            let _ = self.inv.process_with_scratch(acc, &mut time_out[o * n..(o + 1) * n], scratch);
            let scale = 1.0 / n as f32;
            let start = (self.block_index as usize) * b + self.offset + latency;
            let dst = &mut out[o];
            for j in 0..b {
                dst[(start + j) & mask] += self.time_out[o * n + b + j] * scale;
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
            .map(|(b, o, p)| Stage::new(b, o, p, ir_channels, inputs, outputs, &mut planner))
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

    /// Processes one frame and returns the convolved output per output channel
    /// into `out` (which must be zeroed by the caller for this frame or
    /// overwritten). Uses a small stack buffer to avoid per-frame heap use.
    #[inline]
    pub fn process_frame(&mut self, input: &[f32], out: &mut [f32]) {
        let pos = self.pos;
        for i in 0..self.inputs {
            self.hist[i][(pos as usize) & (RING_IN - 1)] = input[i];
        }
        // Silence tracking: -0.0 compares equal to 0.0; NaN does not (safe).
        if input[..self.inputs].iter().all(|&v| v == 0.0) {
            self.silent_run = self.silent_run.saturating_add(1);
        } else {
            self.silent_run = 0;
        }
        let silent_run = self.silent_run;
        let n_inputs = self.inputs;
        // Stages due on this frame.
        for stage in &mut self.stages {
            stage.counter += 1;
            if stage.counter == stage.block {
                stage.counter = 0;
                // Retained spectra cover the last (depth + 1) blocks of
                // input; once the silent run covers that span every MAC
                // term is exactly zero, so skip the transforms.
                let needed = (stage.partitions as u64 + 2) * stage.block as u64;
                if silent_run >= needed {
                    stage.skip_run(n_inputs);
                    continue;
                }
                let paths = &self.paths;
                let hist = &self.hist;
                let ring = &mut self.ring;
                let inputs = self.inputs;
                let outputs = self.outputs;
                let latency = self.latency;
                stage.run(hist, pos + 1, ring, latency, paths, inputs, outputs);
            }
        }
        // Direct head (zero-latency mode only).
        if self.latency == 0 {
            let hpos = self.head_pos;
            for i in 0..self.inputs {
                let base = i * 2 * DIRECT_HEAD;
                self.head_hist[base + hpos] = input[i];
                self.head_hist[base + hpos + DIRECT_HEAD] = input[i];
            }
            let win = hpos + 1;
            if self.silent_run >= DIRECT_HEAD as u64 {
                // The whole head window is silent: every tap product is 0.
                for o in 0..self.outputs {
                    out[o] = 0.0;
                }
            } else {
                for o in 0..self.outputs {
                    let mut acc = 0.0f32;
                    for path in self.paths.iter().filter(|p| p.output == o) {
                        let taps = &self.head_taps
                            [path.ir_channel * DIRECT_HEAD..(path.ir_channel + 1) * DIRECT_HEAD];
                        let hist = &self.head_hist
                            [path.input * 2 * DIRECT_HEAD + win..][..DIRECT_HEAD];
                        acc += fir_dot(taps, hist);
                    }
                    out[o] = acc;
                }
            }
            self.head_pos = (hpos + 1) & (DIRECT_HEAD - 1);
        } else {
            for o in 0..self.outputs {
                out[o] = 0.0;
            }
        }
        let mask = RING_OUT - 1;
        for o in 0..self.outputs {
            let idx = (pos as usize) & mask;
            out[o] += self.ring[o][idx];
            self.ring[o][idx] = 0.0;
        }
        self.pos += 1;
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

/// Stage ladder: (block, offset, partitions).
pub fn build_ladder(ir_frames: usize, latency: usize) -> Vec<(usize, usize, usize)> {
    let mut ladder = Vec::new();
    let head_block = if latency == 0 { DIRECT_HEAD } else { latency };
    let mut block = head_block.max(128);
    let mut offset = if latency == 0 { DIRECT_HEAD } else { 0 };
    // First stage: [offset, 4 * block).
    let end = 4 * block;
    if ir_frames > offset {
        let taps = ir_frames.min(end) - offset;
        ladder.push((block, offset, taps.div_ceil(block)));
    }
    // Doubling stages: [2B, 4B) until the ladder maximum.
    while block * 2 < MAX_BLOCK {
        block *= 2;
        offset = 2 * block;
        if offset >= ir_frames {
            break;
        }
        let end = 4 * block;
        let taps = ir_frames.min(end) - offset;
        ladder.push((block, offset, taps.div_ceil(block)));
    }
    // Final stage: everything from 2 * MAX_BLOCK.
    offset = 2 * MAX_BLOCK;
    if ir_frames > offset {
        let taps = ir_frames - offset;
        ladder.push((MAX_BLOCK, offset, taps.div_ceil(MAX_BLOCK)));
    }
    ladder
}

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
        let l = build_ladder(26424, 0);
        assert_eq!(l[0], (128, 128, 3));
        assert_eq!(l[1], (256, 512, 2));
        let l2 = build_ladder(26424, 1024);
        assert_eq!(l2[0], (1024, 0, 4));
    }
}
