//! Block binaural fold for sources that can be rendered ahead of time (the
//! spatial player's decode worker): the layout's speakers -> 2 ears, uniform overlap-save
//! convolution with large blocks. A block of input gives the same samples of
//! output, so it adds no delay, and one block costs one forward transform per
//! sounding speaker plus two inverse ones.
//!
//! The transform is a complex FFT of one block length: `x[n] + i x[n + block]`,
//! twisted by `e^(i pi n / 2 block)`, multiplies like the negacyclic convolution
//! of the `2 * block` real samples. What wraps around lands in the half that
//! overlap-save discards, so the sign does not matter, and there is no real-FFT
//! step to pay for. Real and imaginary parts are separate planes throughout,
//! which vectorizes without shuffles.
//!
//! Compiled into the spatial crate by `#[path]`: a dependency on this crate would
//! add its `extern "C"` exports to that binary.

/// The width is the layout's channel count (2..=24), given at construction
/// with the fold indices of the centre channel and of every LFE channel:
/// LFEs have no pair of their own, they are lowpassed and summed into the
/// centre speaker's window.
/// Partitions this far below the speaker's energy are not convolved (-120 dB).
const PRUNE: f64 = 1e-12;

/// 120 Hz Butterworth lowpass (RBJ biquad) of the LFE.
struct Lowpass {
    b: [f64; 3],
    a: [f64; 2],
    z: [f64; 2],
}

impl Lowpass {
    fn new(rate: f64) -> Self {
        let (sin, cos) = (2.0 * std::f64::consts::PI * 120.0 / rate).sin_cos();
        let alpha = sin / (2.0 * std::f64::consts::FRAC_1_SQRT_2);
        let a0 = 1.0 + alpha;
        let b = (1.0 - cos) / a0;
        Self { b: [b / 2.0, b, b / 2.0], a: [-2.0 * cos / a0, (1.0 - alpha) / a0], z: [0.0; 2] }
    }

    fn run(&mut self, x: f32) -> f32 {
        let x = f64::from(x);
        let y = self.b[0] * x + self.z[0];
        self.z[0] = self.b[1] * x - self.a[0] * y + self.z[1];
        self.z[1] = self.b[2] * x - self.a[1] * y;
        y as f32
    }

    fn idle(&self) -> bool {
        self.z.iter().all(|z| z.abs() < 1e-9)
    }
}

/// One spectrum: the real parts, then the imaginary parts.
type Spectrum = Box<[f32]>;

/// Stockham radix-4 FFT with one radix-2 stage where needed, unnormalized.
struct Fft {
    /// Per radix-4 stage of `m` butterflies: cos and sin of 1, 2 and 3 steps.
    stages: Vec<(usize, Vec<f32>)>,
    scratch: Vec<f32>,
}

impl Fft {
    fn new(points: usize) -> Self {
        assert!(points.is_power_of_two());
        let mut stages = Vec::new();
        let mut n = points;
        while n >= 4 {
            let m = n / 4;
            let angle = |k: usize, p: usize| -std::f64::consts::TAU * (k * p) as f64 / n as f64;
            let table = |k: usize| {
                (0..m).map(move |p| angle(k, p).cos() as f32).chain((0..m).map(move |p| angle(k, p).sin() as f32))
            };
            stages.push((m, (1..4).flat_map(table).collect()));
            n = m;
        }
        Self { stages, scratch: vec![0.0; 2 * points] }
    }

    /// `e^(-2 pi i k n / points)`; swap `re` and `im` for the inverse.
    fn run(&mut self, re: &mut [f32], im: &mut [f32]) {
        let points = re.len();
        let (sr, si) = self.scratch.split_at_mut(points);
        let mut stride = 1;
        let mut swapped = false;
        for (m, twiddles) in &self.stages {
            if swapped {
                radix_four(sr, si, re, im, *m, stride, twiddles);
            } else {
                radix_four(re, im, sr, si, *m, stride, twiddles);
            }
            swapped = !swapped;
            stride *= 4;
        }
        if stride < points {
            if swapped {
                radix_two(sr, si, re, im);
            } else {
                radix_two(re, im, sr, si);
            }
            swapped = !swapped;
        }
        if swapped {
            re.copy_from_slice(sr);
            im.copy_from_slice(si);
        }
    }
}

fn radix_two(xr: &[f32], xi: &[f32], yr: &mut [f32], yi: &mut [f32]) {
    for (x, y) in [(xr, yr), (xi, yi)] {
        let (a, b) = x.split_at(x.len() / 2);
        let (sum, difference) = y.split_at_mut(a.len());
        for (((a, b), s), d) in a.iter().zip(b).zip(sum).zip(difference) {
            *s = a + b;
            *d = a - b;
        }
    }
}

#[inline(always)]
fn quarters(x: &[f32], n: usize) -> [&[f32]; 4] {
    std::array::from_fn(|k| &x[k * n..][..n])
}

#[inline(always)]
fn quarters_mut(x: &mut [f32], n: usize) -> [&mut [f32]; 4] {
    let (a, x) = x.split_at_mut(n);
    let (b, x) = x.split_at_mut(n);
    let (c, x) = x.split_at_mut(n);
    [a, b, c, &mut x[..n]]
}

/// The four outputs of one butterfly, before their twiddles.
#[inline(always)]
fn butterfly(r: [f32; 4], i: [f32; 4]) -> ([f32; 4], [f32; 4]) {
    let (acr, aci, amr, ami) = (r[0] + r[2], i[0] + i[2], r[0] - r[2], i[0] - i[2]);
    let (bdr, bdi, bmr, bmi) = (r[1] + r[3], i[1] + i[3], r[1] - r[3], i[1] - i[3]);
    ([acr + bdr, amr + bmi, acr - bdr, amr - bmi], [aci + bdi, ami - bmr, aci - bdi, ami + bmr])
}

fn radix_four(xr: &[f32], xi: &[f32], yr: &mut [f32], yi: &mut [f32], m: usize, stride: usize, twiddles: &[f32]) {
    let quarter = m * stride;
    let ([ar, br, cr, dr], [ai, bi, ci, di]) = (quarters(xr, quarter), quarters(xi, quarter));
    let w: [&[f32]; 6] = std::array::from_fn(|k| &twiddles[k * m..][..m]);
    if stride == 1 {
        // One butterfly after the other: groups of four across, then transposed.
        let groups = yr.chunks_exact_mut(16).zip(yi.chunks_exact_mut(16));
        for (g, (yr, yi)) in groups.enumerate() {
            let (mut ur, mut ui) = ([[0.0f32; 4]; 4], [[0.0f32; 4]; 4]);
            let at = |x: &[f32]| -> [f32; 4] { x[4 * g..4 * g + 4].try_into().expect("four") };
            let (ar, br, cr, dr) = (at(ar), at(br), at(cr), at(dr));
            let (ai, bi, ci, di) = (at(ai), at(bi), at(ci), at(di));
            let w = w.map(at);
            for q in 0..4 {
                let (r, i) = butterfly([ar[q], br[q], cr[q], dr[q]], [ai[q], bi[q], ci[q], di[q]]);
                (ur[0][q], ui[0][q]) = (r[0], i[0]);
                for k in 1..4 {
                    let (c, s) = (w[2 * k - 2][q], w[2 * k - 1][q]);
                    ur[k][q] = r[k] * c - i[k] * s;
                    ui[k][q] = r[k] * s + i[k] * c;
                }
            }
            for q in 0..4 {
                for k in 0..4 {
                    yr[4 * q + k] = ur[k][q];
                    yi[4 * q + k] = ui[k][q];
                }
            }
        }
        return;
    }
    let outputs = yr.chunks_exact_mut(4 * stride).zip(yi.chunks_exact_mut(4 * stride));
    for (p, (yr, yi)) in outputs.enumerate() {
        let w = w.map(|w| w[p]);
        let (from, to) = (p * stride, (p + 1) * stride);
        let (ar, br, cr, dr) = (&ar[from..to], &br[from..to], &cr[from..to], &dr[from..to]);
        let (ai, bi, ci, di) = (&ai[from..to], &bi[from..to], &ci[from..to], &di[from..to]);
        let ([r0, r1, r2, r3], [i0, i1, i2, i3]) = (quarters_mut(yr, stride), quarters_mut(yi, stride));
        for q in 0..stride {
            let (r, i) = butterfly([ar[q], br[q], cr[q], dr[q]], [ai[q], bi[q], ci[q], di[q]]);
            (r0[q], i0[q]) = (r[0], i[0]);
            (r1[q], i1[q]) = (r[1] * w[0] - i[1] * w[1], r[1] * w[1] + i[1] * w[0]);
            (r2[q], i2[q]) = (r[2] * w[2] - i[2] * w[3], r[2] * w[3] + i[2] * w[2]);
            (r3[q], i3[q]) = (r[3] * w[4] - i[3] * w[5], r[3] * w[5] + i[3] * w[4]);
        }
    }
}

/// The transform described at the top of this file.
struct Transform {
    fft: Fft,
    /// `e^(-i pi n / 2 block)`: cosines, then sines.
    twist: Vec<f32>,
}

impl Transform {
    fn new(block: usize) -> Self {
        let angle = |n: usize| -std::f64::consts::PI * n as f64 / (2 * block) as f64;
        let twist = (0..block).map(|n| angle(n).cos() as f32).chain((0..block).map(|n| angle(n).sin() as f32));
        Self { fft: Fft::new(block), twist: twist.collect() }
    }

    /// `2 * block` samples to a spectrum.
    fn forward(&mut self, time: &[f32], spectrum: &mut [f32]) {
        let block = time.len() / 2;
        let (first, second) = time.split_at(block);
        let (cos, sin) = self.twist.split_at(block);
        let (re, im) = spectrum.split_at_mut(block);
        for n in 0..block {
            // The twist conjugated, to go with the conjugate placement below.
            re[n] = first[n] * cos[n] + second[n] * sin[n];
            im[n] = first[n] * sin[n] - second[n] * cos[n];
        }
        self.fft.run(re, im);
    }

    /// The second half of the samples; the spectrum is used up.
    fn inverse(&mut self, spectrum: &mut [f32], out: &mut [f32]) {
        let block = out.len();
        let (re, im) = spectrum.split_at_mut(block);
        self.fft.run(im, re);
        let (cos, sin) = self.twist.split_at(block);
        for n in 0..block {
            out[n] = re[n] * sin[n] - im[n] * cos[n];
        }
    }
}

/// Bins accumulated at once: the tile's accumulator stays in cache while
/// every term streams past it, instead of the whole spectrum being
/// re-read and re-written per term. Per bin the terms still add in the
/// same order, so the result is bit-identical to the untiled loop.
const TILE: usize = 4096;

/// `acc += x * h` over one tile of bins (real and imaginary planes given
/// separately). On wasm32 the loop runs four lanes wide with plain
/// simd128 multiply/add/subtract, in the scalar loop's order, so the
/// result is bit-identical to it (relaxed-simd FMA is not assumed: every
/// browser MyBRIR runs on already passes the simd128 probe).
#[inline]
fn multiply_add(
    ar: &mut [f32],
    ai: &mut [f32],
    xr: &[f32],
    xi: &[f32],
    hr: &[f32],
    hi: &[f32],
) {
    #[cfg(all(target_arch = "wasm32", target_feature = "simd128"))]
    {
        unsafe { multiply_add_wasm(ar, ai, xr, xi, hr, hi) }
        return;
    }
    #[allow(unreachable_code)]
    {
        for k in 0..ar.len() {
            ar[k] += xr[k] * hr[k] - xi[k] * hi[k];
            ai[k] += xr[k] * hi[k] + xi[k] * hr[k];
        }
    }
}

#[cfg(all(target_arch = "wasm32", target_feature = "simd128"))]
unsafe fn multiply_add_wasm(
    ar: &mut [f32],
    ai: &mut [f32],
    xr: &[f32],
    xi: &[f32],
    hr: &[f32],
    hi: &[f32],
) {
    use core::arch::wasm32::*;
    let bins = ar.len();
    let mut k = 0;
    let end = bins & !3;
    while k < end {
        // SAFETY: `k + 4 <= bins` for every slice involved.
        unsafe {
            let load = |s: &[f32]| v128_load(s.as_ptr().add(k) as *const v128);
            let (xrv, xiv, hrv, hiv) = (load(xr), load(xi), load(hr), load(hi));
            let arv = f32x4_add(f32x4_sub(f32x4_mul(xrv, hrv), f32x4_mul(xiv, hiv)), load(ar));
            let aiv = f32x4_add(f32x4_add(f32x4_mul(xrv, hiv), f32x4_mul(xiv, hrv)), load(ai));
            v128_store(ar.as_mut_ptr().add(k) as *mut v128, arv);
            v128_store(ai.as_mut_ptr().add(k) as *mut v128, aiv);
        }
        k += 4;
    }
    for k in k..bins {
        ar[k] += xr[k] * hr[k] - xi[k] * hi[k];
        ai[k] += xr[k] * hi[k] + xi[k] * hr[k];
    }
}

struct Speaker {
    /// Per ear, the partitions worth convolving and their delay in blocks.
    ears: [Vec<(usize, Spectrum)>; 2],
    /// Input spectra, a ring over blocks; `false` where the block was silent.
    history: Vec<(bool, Spectrum)>,
    /// The previous block, then the current one.
    window: Vec<f32>,
    gain: f32,
}

pub struct Fold {
    block: usize,
    transform: Transform,
    speakers: Vec<Speaker>,
    is_lfe: Vec<bool>,
    targets: Vec<f32>,
    /// Fold index of the centre channel, `usize::MAX` when there is none.
    centre: usize,
    /// Fold indices of the LFE channels, with their gains and lowpasses.
    lfes: Vec<usize>,
    lfe_gains: Vec<f32>,
    lowpasses: Vec<Lowpass>,
    at: usize,
    partitions: usize,
    acc: Spectrum,
}

impl Fold {
    /// `irs` holds, per channel of the layout, `taps` samples for the left
    /// ear and then the right one. Each speaker's pair is scaled to unit
    /// energy. An LFE channel has no position: it is summed, lowpassed, into
    /// the centre speaker (`centre` fold index, `usize::MAX` for none).
    pub fn new(
        block: usize,
        rate: f64,
        irs: &[f32],
        taps: usize,
        count: usize,
        centre: usize,
        lfes: &[usize],
    ) -> Result<Self, String> {
        Self::read(block, rate, irs.len(), taps, count, centre, lfes, |at, pair| {
            pair.copy_from_slice(&irs[at..][..pair.len()])
        })
    }

    /// `new` for `samples` that `copy` hands over in parts: it fills a slice with
    /// those from an index on.
    #[allow(clippy::too_many_arguments)]
    pub fn read(
        block: usize,
        rate: f64,
        samples: usize,
        taps: usize,
        count: usize,
        centre: usize,
        lfes: &[usize],
        copy: impl Fn(usize, &mut [f32]),
    ) -> Result<Self, String> {
        if taps == 0 || count == 0 || samples != count * 2 * taps {
            return Err(format!("The speaker set needs {} samples, not {samples}.", count * 2 * taps));
        }
        if (centre != usize::MAX && centre >= count) || lfes.iter().any(|&l| l >= count || l == centre) {
            return Err("The speaker set names a channel it does not have.".into());
        }
        if !lfes.is_empty() && centre == usize::MAX {
            return Err("The speaker set has an LFE but no centre to sum it into.".into());
        }
        let is_lfe: Vec<bool> = (0..count).map(|i| lfes.contains(&i)).collect();
        let mut pair = vec![0.0; 2 * taps];
        let mut transform = Transform::new(block);
        let empty = || vec![0.0f32; 2 * block].into_boxed_slice();
        let mut time = vec![0.0; 2 * block];
        let mut partitions = 1;
        let mut speakers = Vec::with_capacity(count);
        for index in 0..count {
            copy(index * 2 * taps, &mut pair);
            if pair.iter().any(|v| !v.is_finite()) {
                return Err("The speaker set has non-finite samples.".into());
            }
            let energy: f64 = pair.iter().map(|&v| f64::from(v) * f64::from(v)).sum();
            if !is_lfe[index] && energy < 1e-20 {
                return Err(format!("Speaker {index} of the set is silent."));
            }
            // The inverse transform is unnormalized.
            let scale = 1.0 / energy.max(1e-20).sqrt() / block as f64;
            let mut ears = [Vec::new(), Vec::new()];
            if !is_lfe[index] {
                for (ear, ir) in ears.iter_mut().zip(pair.chunks_exact(taps)) {
                    for (delay, part) in ir.chunks(block).enumerate() {
                        if part.iter().map(|&v| f64::from(v) * f64::from(v)).sum::<f64>() <= energy * PRUNE {
                            continue;
                        }
                        time.fill(0.0);
                        for (t, &v) in time.iter_mut().zip(part) {
                            *t = (f64::from(v) * scale) as f32;
                        }
                        let mut spectrum = empty();
                        transform.forward(&time, &mut spectrum);
                        partitions = partitions.max(delay + 1);
                        ear.push((delay, spectrum));
                    }
                }
            }
            speakers.push(Speaker { ears, history: Vec::new(), window: Vec::new(), gain: 0.0 });
        }
        for (index, speaker) in speakers.iter_mut().enumerate() {
            if !is_lfe[index] {
                speaker.history = (0..partitions).map(|_| (false, empty())).collect();
                speaker.window = vec![0.0; 2 * block];
            }
        }
        Ok(Self {
            block,
            transform,
            speakers,
            is_lfe,
            targets: vec![1.0; count],
            centre,
            lfes: lfes.to_vec(),
            lfe_gains: vec![0.0; lfes.len()],
            lowpasses: lfes.iter().map(|_| Lowpass::new(rate)).collect(),
            at: 0,
            partitions,
            acc: empty(),
        })
    }

    pub fn block(&self) -> usize {
        self.block
    }

    /// Length of the response in blocks: what is left to hear after the input ends.
    pub fn partitions(&self) -> usize {
        self.partitions
    }

    /// Linear gains, reached by a ramp over the next block.
    /// Per-channel gains, in fold order; reached by a ramp over the next block.
    pub fn set_gains(&mut self, gains: &[f32]) {
        debug_assert_eq!(gains.len(), self.targets.len());
        if gains.len() == self.targets.len() {
            self.targets.copy_from_slice(gains);
        }
    }

    /// Forget the past (a seek or another track). Gains apply at once.
    pub fn reset(&mut self) {
        for (speaker, &target) in self.speakers.iter_mut().zip(&self.targets) {
            speaker.history.iter_mut().for_each(|(sounding, _)| *sounding = false);
            speaker.window.fill(0.0);
            speaker.gain = target;
        }
        for (k, &lfe) in self.lfes.iter().enumerate() {
            self.lfe_gains[k] = self.targets[lfe];
            self.lowpasses[k].z = [0.0; 2];
        }
    }

    /// Fold one block. `input` is planar, `channels * block` samples.
    pub fn process(&mut self, input: &[f32], left: &mut [f32], right: &mut [f32]) {
        let n = self.block;
        debug_assert_eq!(input.len(), self.speakers.len() * n);
        self.at = (self.at + 1) % self.partitions;
        for index in 0..self.speakers.len() {
            if self.is_lfe[index] {
                continue;
            }
            let speaker = &mut self.speakers[index];
            let (past, now) = speaker.window.split_at_mut(n);
            past.copy_from_slice(now);
            let (from, to) = (speaker.gain, self.targets[index]);
            let step = (to - from) / n as f32;
            let source = &input[index * n..][..n];
            if step == 0.0 {
                now.iter_mut().zip(source).for_each(|(o, &x)| *o = x * to);
            } else {
                now.iter_mut().zip(source).enumerate().for_each(|(i, (o, &x))| *o = x * (from + step * (i + 1) as f32));
            }
            speaker.gain = to;
            if index == self.centre {
                for k in 0..self.lfes.len() {
                    let lfe = self.lfes[k];
                    let source = &input[lfe * n..][..n];
                    let (from, to) = (self.lfe_gains[k], self.targets[lfe]);
                    let step = (to - from) / n as f32;
                    if !self.lowpasses[k].idle() || source.iter().any(|&x| x != 0.0) {
                        for (i, (o, &x)) in now.iter_mut().zip(source).enumerate() {
                            *o += self.lowpasses[k].run(x) * (from + step * (i + 1) as f32);
                        }
                    }
                    self.lfe_gains[k] = to;
                }
            }
            let (sounding, spectrum) = &mut speaker.history[self.at];
            *sounding = speaker.window.iter().any(|&x| x != 0.0);
            if *sounding {
                self.transform.forward(&speaker.window, spectrum);
            }
        }
        for (ear, out) in [left, right].into_iter().enumerate() {
            let sounding = self.speakers.iter().any(|speaker| {
                speaker.ears[ear].iter().any(|&(delay, _)| {
                    speaker.history[(self.at + self.partitions - delay) % self.partitions].0
                })
            });
            if !sounding {
                out[..n].fill(0.0);
                continue;
            }
            let (acc_re, acc_im) = self.acc.split_at_mut(n);
            for tile in (0..n).step_by(TILE) {
                let end = (tile + TILE).min(n);
                acc_re[tile..end].fill(0.0);
                acc_im[tile..end].fill(0.0);
                for speaker in &self.speakers {
                    for (delay, h) in &speaker.ears[ear] {
                        let (active, x) = &speaker.history[(self.at + self.partitions - delay) % self.partitions];
                        if !*active {
                            continue;
                        }
                        let (xr, xi) = x.split_at(n);
                        let (hr, hi) = h.split_at(n);
                        multiply_add(
                            &mut acc_re[tile..end],
                            &mut acc_im[tile..end],
                            &xr[tile..end],
                            &xi[tile..end],
                            &hr[tile..end],
                            &hi[tile..end],
                        );
                    }
                }
            }
            self.transform.inverse(&mut self.acc, &mut out[..n]);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Rng(u32);
    impl Rng {
        fn next(&mut self) -> f32 {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 17;
            self.0 ^= self.0 << 5;
            self.0 as f32 / u32::MAX as f32 - 0.5
        }
    }

    fn set(count: usize, taps: usize, decay: f64) -> Vec<f32> {
        let mut rng = Rng(7);
        (0..count * 2 * taps)
            .map(|i| (f64::from(rng.next()) * (-((i % taps) as f64) * decay).exp()) as f32)
            .collect()
    }

    /// The fold against direct convolution in f64, gains and LFEs included.
    fn error_db(count: usize, centre: usize, lfes: &[usize], block: usize, taps: usize, decay: f64) -> f64 {
        const BLOCKS: usize = 7;
        let irs = set(count, taps, decay);
        let gains: Vec<f32> = (0..count).map(|i| if i == count / 2 { 0.0 } else { 0.5 + i as f32 * 0.05 }).collect();
        let mut rng = Rng(99);
        // The last channel is silent for a while, to exercise the skipping.
        let input: Vec<Vec<f32>> = (0..count)
            .map(|s| (0..BLOCKS * block).map(|i| if s == count - 1 && i / block < 4 { 0.0 } else { rng.next() }).collect())
            .collect();
        let mut fold = Fold::new(block, 48000.0, &irs, taps, count, centre, lfes).unwrap();
        fold.set_gains(&gains);
        fold.reset();
        let mut got = [Vec::new(), Vec::new()];
        for b in 0..BLOCKS {
            let planar: Vec<f32> = input.iter().flat_map(|x| x[b * block..][..block].to_vec()).collect();
            let (mut l, mut r) = (vec![0.0; block], vec![0.0; block]);
            fold.process(&planar, &mut l, &mut r);
            got[0].extend(l);
            got[1].extend(r);
        }
        let lfe_inputs: Vec<Vec<f32>> = lfes
            .iter()
            .map(|&lfe| {
                let mut lowpass = Lowpass::new(48000.0);
                input[lfe].iter().map(|&x| lowpass.run(x)).collect()
            })
            .collect();
        let (mut signal, mut error) = (0.0, 0.0);
        for (ear, got) in got.iter().enumerate() {
            for t in (0..BLOCKS * block).step_by(37) {
                let mut want = 0.0f64;
                for s in 0..count {
                    let (x, position): (&[f32], usize) = match lfes.iter().position(|&l| l == s) {
                        Some(k) => (&lfe_inputs[k], centre),
                        None => (&input[s], s),
                    };
                    let pair = &irs[position * 2 * taps..][..2 * taps];
                    let energy: f64 = pair.iter().map(|&v| f64::from(v).powi(2)).sum();
                    let sum: f64 =
                        (0..taps.min(t + 1)).map(|k| f64::from(pair[ear * taps + k]) * f64::from(x[t - k])).sum();
                    want += sum / energy.sqrt() * f64::from(gains[s]);
                }
                signal += want * want;
                error += (want - f64::from(got[t])).powi(2);
            }
        }
        10.0 * (error / signal).log10()
    }

    #[test]
    fn equals_direct_convolution() {
        let cases: &[(usize, usize, &[usize], usize, usize, f64)] = &[
            (2, usize::MAX, &[], 512, 256, 0.02),
            (6, 2, &[3], 512, 512, 0.0),
            (12, 2, &[3], 512, 1500, 0.001),
            (14, 2, &[3], 2048, 5000, 0.0005),
            (16, 2, &[3], 512, 1500, 0.001),
            (24, 2, &[3, 9], 512, 1500, 0.001),
        ];
        for &(count, centre, lfes, block, taps, decay) in cases {
            let db = error_db(count, centre, lfes, block, taps, decay);
            assert!(db < -120.0, "count {count}, block {block}, {taps} taps: {db:.1} dB");
        }
    }

    /// Dropping partitions below -120 dB stays below it.
    #[test]
    fn pruned_tail() {
        let mut irs = set(12, 4096, 0.02);
        irs[4000] = 1e-9;
        let fold = Fold::new(512, 48000.0, &irs, 4096, 12, 2, &[3]).unwrap();
        assert!(fold.partitions() < 8);
        assert!(error_db(12, 2, &[3], 512, 4096, 0.02) < -110.0);
    }

    #[test]
    fn gain_changes_ramp_without_a_jump() {
        let irs = vec![1.0f32; 4];
        let mut fold = Fold::new(256, 48000.0, &irs, 1, 2, usize::MAX, &[]).unwrap();
        fold.reset();
        let mut input = vec![0.0; 2 * 256];
        input[..256].fill(1.0);
        let (mut l, mut r) = (vec![0.0; 256], vec![0.0; 256]);
        fold.process(&input, &mut l, &mut r);
        let last = l[255];
        fold.set_gains(&[0.0, 0.0]);
        fold.process(&input, &mut l, &mut r);
        assert!((last - l[0]).abs() < 0.01 && l[255].abs() < 1e-5);
        assert!(l.windows(2).all(|w| (w[0] - w[1]).abs() < 0.01));
    }

    #[test]
    fn refuses_bad_sets() {
        assert!(Fold::new(512, 48000.0, &[0.0; 10], 4, 2, 0, &[]).is_err());
        assert!(Fold::new(512, 48000.0, &vec![0.0; 16], 4, 2, 0, &[]).is_err());
        assert!(Fold::new(512, 48000.0, &vec![0.0; 16], 0, 2, 0, &[]).is_err());
        assert!(Fold::new(512, 48000.0, &vec![1.0; 32], 4, 2, usize::MAX, &[1]).is_err());
    }
}
