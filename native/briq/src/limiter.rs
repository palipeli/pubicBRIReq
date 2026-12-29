//! The output limiter: Chrome's DynamicsCompressorNode without a knee, made to give the
//! same sound (tests/limiter.py) for a fraction of its cost.
//!
//! The node takes several logarithms, powers and a sine per frame whatever it hears.
//! Here only frames above the threshold need them: below it the attenuation is exactly 1,
//! and once both followers have come to rest the gain is a constant.
//!
//! The algorithm is that of Blink's `DynamicsCompressor`, whose notice follows.

/*
 * Copyright (C) 2011 Google Inc. All rights reserved.
 *
 * Redistribution and use in source and binary forms, with or without
 * modification, are permitted provided that the following conditions
 * are met:
 *
 * 1.  Redistributions of source code must retain the above copyright
 *     notice, this list of conditions and the following disclaimer.
 * 2.  Redistributions in binary form must reproduce the above copyright
 *     notice, this list of conditions and the following disclaimer in the
 *     documentation and/or other materials provided with the distribution.
 * 3.  Neither the name of Apple Computer, Inc. ("Apple") nor the names of
 *     its contributors may be used to endorse or promote products derived
 *     from this software without specific prior written permission.
 *
 * THIS SOFTWARE IS PROVIDED BY APPLE AND ITS CONTRIBUTORS "AS IS" AND ANY
 * EXPRESS OR IMPLIED WARRANTIES, INCLUDING, BUT NOT LIMITED TO, THE IMPLIED
 * WARRANTIES OF MERCHANTABILITY AND FITNESS FOR A PARTICULAR PURPOSE ARE
 * DISCLAIMED. IN NO EVENT SHALL APPLE OR ITS CONTRIBUTORS BE LIABLE FOR ANY
 * DIRECT, INDIRECT, INCIDENTAL, SPECIAL, EXEMPLARY, OR CONSEQUENTIAL DAMAGES
 * (INCLUDING, BUT NOT LIMITED TO, PROCUREMENT OF SUBSTITUTE GOODS OR SERVICES;
 * LOSS OF USE, DATA, OR PROFITS; OR BUSINESS INTERRUPTION) HOWEVER CAUSED AND
 * ON ANY THEORY OF LIABILITY, WHETHER IN CONTRACT, STRICT LIABILITY, OR TORT
 * (INCLUDING NEGLIGENCE OR OTHERWISE) ARISING IN ANY WAY OUT OF THE USE OF
 * THIS SOFTWARE, EVEN IF ADVISED OF THE POSSIBILITY OF SUCH DAMAGE.
 */

use core::f32::consts::{FRAC_PI_2, LN_10};
use wide::f32x4;

const DIVISION: usize = 32;
/// Blink's look-ahead ends below 1024 frames; a division more has to fit in.
const RING: usize = 2048;

fn db(x: f32) -> f32 {
    20.0 * x.log10()
}

fn linear(db: f32) -> f32 {
    10f32.powf(0.05 * db)
}

struct Curve {
    db_threshold: f32,
    threshold: f32,
    slope: f32,
    makeup: f32,
    attack_frames: f32,
    detector_frames: f32,
    /// How fast the detector recovers while nothing is above the threshold.
    recovery: f32,
    release: [f32; 5],
}

impl Curve {
    fn new(params: &[f64], rate: f32) -> Curve {
        let [db_threshold, ratio, attack, release] = core::array::from_fn(|i| params[i] as f32);
        let release_frames = rate * release;
        // A curve through the release times at 0, 5, 10 and 15 dB of reduction.
        const ZONES: [f32; 4] = [0.09, 0.16, 0.42, 0.98];
        const FIT: [[f32; 4]; 5] = [
            [0.9999999999999998, 1.8432219684323923e-16, -1.9373394351676423e-16, 8.824516011816245e-18],
            [-1.5788320352845888, 2.3305837032074286, -0.9141194204840429, 0.1623677525612032],
            [0.5334142869106424, -1.272736789213631, 0.9258856042207512, -0.18656310191776226],
            [0.08783463138207234, -0.1694162967925622, 0.08588057951595272, -0.00429891410546283],
            [-0.042416883008123074, 0.1115693827987602, -0.09764676325265872, 0.028494263462021576],
        ];
        let detector_frames = 0.0025 * rate;
        let mut curve = Curve {
            db_threshold,
            threshold: linear(db_threshold),
            slope: 1.0 / ratio,
            makeup: 1.0,
            attack_frames: attack.max(0.001) * rate,
            detector_frames,
            recovery: linear(2.0 / detector_frames) - 1.0,
            release: FIT.map(|row| release_frames * row.iter().zip(ZONES).map(|(a, b)| a * b).sum::<f32>()),
        };
        curve.makeup = (1.0 / curve.shaped(1.0)).powf(0.6);
        curve
    }

    /// How much each level is attenuated, and how fast the detector recovers to that.
    fn attenuation(&self, peaks: &[f32; DIVISION], out: &mut [f32; DIVISION], recovery: &mut [f32; DIVISION]) {
        let threshold = f32x4::splat(self.threshold);
        let db = 0.05 * LN_10; // as a natural logarithm
        for i in (0..DIVISION).step_by(4) {
            let peak = f32x4::from(<[f32; 4]>::try_from(&peaks[i..i + 4]).unwrap());
            let above = peak.simd_ge(threshold);
            let ln = (peak.max(threshold).ln() - self.db_threshold * db) * (self.slope - 1.0);
            let slowed = (-ln).max(f32x4::splat(2.0 * db)) / self.detector_frames;
            out[i..i + 4].copy_from_slice(&above.select(ln.exp(), f32x4::ONE).to_array());
            let recovers = above.select(slowed.exp() - 1.0, f32x4::splat(self.recovery));
            recovery[i..i + 4].copy_from_slice(&recovers.to_array());
        }
    }

    fn shaped(&self, x: f32) -> f32 {
        if x < self.threshold { x } else { linear(self.db_threshold + self.slope * (db(x) - self.db_threshold)) }
    }
}

pub struct Limiter {
    pub params: Vec<f64>,
    rate: f32,
    curve: Curve,
    /// Follow the level (at once down, slowly up) and the gain it asks for.
    detector: f32,
    gain: f32,
    /// The largest reduction asked for in this attack, -1 outside one.
    attack_db: f32,
    /// Nothing changed in the last division, and all of it was below the threshold.
    resting: bool,
    /// Cached `total()` while `resting` is true (avoids calling sin() every block).
    rest_gain: f32,
    ring: [Vec<f32>; 2],
    pos: usize,
    delay: usize,
}

impl Limiter {
    pub fn new(params: Vec<f64>, rate: f64) -> Limiter {
        let rate = rate as f32;
        Limiter {
            curve: Curve::new(&params, rate),
            params,
            rate,
            detector: 0.0,
            gain: 1.0,
            attack_db: -1.0,
            resting: false,
            rest_gain: 1.0,
            ring: [vec![0.0; RING], vec![0.0; RING]],
            pos: 0,
            delay: ((0.006 * rate) as usize).min(1023),
        }
    }

    pub fn refresh(&mut self) {
        self.curve = Curve::new(&self.params, self.rate);
        self.resting = false;
    }

    pub fn reset(&mut self) {
        (self.detector, self.gain, self.attack_db, self.resting, self.rest_gain) = (0.0, 1.0, -1.0, false, 1.0);
        self.ring.iter_mut().for_each(|r| r.fill(0.0));
    }

    pub fn delay(&self) -> usize {
        self.delay
    }

    pub fn resting(&self) -> bool {
        self.resting
    }

    pub fn process(&mut self, left: &mut [f32], right: &mut [f32]) {
        let frames = left.len().min(right.len());
        if frames == 0 {
            return;
        }
        // Whole-block resting fast path: if already at rest and every sample in
        // the block stays below threshold, skip 32-frame subdivisions, stack peak
        // buffers, and sin() recomputation — do one SIMD peak scan, one bulk
        // delay-line copy, and one SIMD constant gain multiply.
        if self.resting && frames <= RING - self.delay {
            let mut m0 = f32x4::ZERO;
            let mut m1 = f32x4::ZERO;
            let mut i = 0;
            let lp = left.as_ptr();
            let rp = right.as_ptr();
            while i + 8 <= frames {
                // SAFETY: i + 8 <= frames <= left.len(), right.len().
                let (l0, r0, l1, r1) = unsafe {
                    (
                        f32x4::from_array(*(lp.add(i) as *const [f32; 4])),
                        f32x4::from_array(*(rp.add(i) as *const [f32; 4])),
                        f32x4::from_array(*(lp.add(i + 4) as *const [f32; 4])),
                        f32x4::from_array(*(rp.add(i + 4) as *const [f32; 4])),
                    )
                };
                m0 = m0.fast_max(l0.abs().fast_max(r0.abs()));
                m1 = m1.fast_max(l1.abs().fast_max(r1.abs()));
                i += 8;
            }
            let mut loudest = m0.fast_max(m1).to_array().into_iter().fold(0.0f32, f32::max);
            while i < frames {
                loudest = loudest.max(left[i].abs().max(right[i].abs()));
                i += 1;
            }
            if loudest < self.curve.threshold {
                let pos = self.pos;
                let from = (pos + RING - self.delay) & (RING - 1);
                let gain = self.rest_gain;
                for (ring, x) in self.ring.iter_mut().zip([&mut left[..frames], &mut right[..frames]]) {
                    let w1 = frames.min(RING - pos);
                    ring[pos..pos + w1].copy_from_slice(&x[..w1]);
                    if w1 < frames {
                        ring[..frames - w1].copy_from_slice(&x[w1..]);
                    }
                    let r1 = frames.min(RING - from);
                    crate::scale_f32_slice(&mut x[..r1], &ring[from..from + r1], gain);
                    if r1 < frames {
                        crate::scale_f32_slice(&mut x[r1..], &ring[..frames - r1], gain);
                    }
                }
                self.pos = (pos + frames) & (RING - 1);
                return;
            }
        }
        for (l, r) in left.chunks_mut(DIVISION).zip(right.chunks_mut(DIVISION)) {
            self.division(l, r);
        }
    }

    fn division(&mut self, l: &mut [f32], r: &mut [f32]) {
        let mut peaks = [0.0f32; DIVISION];
        let mut most = f32x4::ZERO;
        let four = |x: &[f32]| f32x4::from(<[f32; 4]>::try_from(x).unwrap());
        for ((p, l), r) in peaks.chunks_exact_mut(4).zip(l.chunks_exact(4)).zip(r.chunks_exact(4)) {
            let peak = four(l).abs().fast_max(four(r).abs());
            most = most.fast_max(peak);
            p.copy_from_slice(&peak.to_array());
        }
        let whole = l.len() & !3;
        for i in whole..l.len() {
            peaks[i] = l[i].abs().max(r[i].abs());
        }
        let loudest = most.to_array().into_iter().chain(peaks[whole..].iter().copied()).fold(0.0, f32::max);
        let quiet = loudest < self.curve.threshold;
        for (ring, x) in self.ring.iter_mut().zip([&*l, &*r]) {
            let first = x.len().min(RING - self.pos);
            ring[self.pos..self.pos + first].copy_from_slice(&x[..first]);
            ring[..x.len() - first].copy_from_slice(&x[first..]);
        }
        let from = (self.pos + RING - self.delay) & (RING - 1);
        for (ring, x) in self.ring.iter().zip([&mut *l, &mut *r]) {
            let first = x.len().min(RING - from);
            x[..first].copy_from_slice(&ring[from..from + first]);
            let rest = x.len() - first;
            x[first..].copy_from_slice(&ring[..rest]);
        }
        self.pos = (self.pos + l.len()) & (RING - 1);

        if quiet && self.resting {
            let gain = self.rest_gain;
            let gv = f32x4::splat(gain);
            for channel in [l, r] {
                let mut k = 0;
                while k + 4 <= channel.len() {
                    let v = f32x4::from(<[f32; 4]>::try_from(&channel[k..k + 4]).unwrap()) * gv;
                    channel[k..k + 4].copy_from_slice(&v.to_array());
                    k += 4;
                }
                for x in &mut channel[k..] {
                    *x *= gain;
                }
            }
            return;
        }
        let before = (self.detector, self.gain);
        let (goal, step) = self.envelope();
        let mut attenuation = [1.0; DIVISION];
        let mut recovery = [self.curve.recovery; DIVISION];
        if !quiet {
            self.curve.attenuation(&peaks, &mut attenuation, &mut recovery);
        }
        let mut gains = [0.0; DIVISION];
        for ((gain, a), recovery) in gains[..l.len()].iter_mut().zip(attenuation).zip(recovery) {
            let rate = if a > self.detector { recovery } else { 1.0 };
            let detector = (self.detector + (a - self.detector) * rate).min(1.0);
            self.detector = if detector.is_finite() { detector } else { 1.0 };
            self.gain = if step < 1.0 { self.gain + (goal - self.gain) * step } else { (self.gain * step).min(1.0) };
            *gain = self.gain;
        }
        for gains in gains.chunks_exact_mut(4) {
            let x = f32x4::from(<[f32; 4]>::try_from(&*gains).unwrap());
            gains.copy_from_slice(&self.applied(x).to_array());
        }
        for ((gain, l), r) in gains.into_iter().zip(l).zip(r) {
            (*l, *r) = (*l * gain, *r * gain);
        }
        self.resting = quiet && before == (self.detector, self.gain);
        if self.resting {
            self.rest_gain = self.total();
        }
    }

    /// The gains to apply: a sine smooths the ends of their way.
    #[inline(always)]
    fn applied(&self, gain: f32x4) -> f32x4 {
        (gain * FRAC_PI_2).sin() * self.curve.makeup
    }

    fn total(&self) -> f32 {
        self.applied(f32x4::splat(self.gain)).to_array()[0]
    }

    /// Where the gain goes in this division, and its step per frame: below 1 a share of
    /// the way (attack), else a factor (release).
    fn envelope(&mut self) -> (f32, f32) {
        // Undoes the sine.
        let goal = self.detector.asin() / FRAC_PI_2;
        let releasing = goal > self.gain;
        let finite = |x: f32, or: f32| if x.is_finite() { x } else { or };
        let diff = if goal == 0.0 { if releasing { -1.0 } else { 1.0 } } else { db(self.gain / goal) };
        if releasing {
            self.attack_db = -1.0;
            let x = 0.25 * (finite(diff, -1.0).clamp(-12.0, 0.0) + 12.0);
            let x2 = x * x;
            let [a, b, c, d, e] = self.curve.release;
            let frames = a + b * x + c * x2 + d * (x2 * x) + e * (x2 * x2);
            (goal, linear(5.0 / frames))
        } else {
            let diff = finite(diff, 1.0);
            if self.attack_db == -1.0 || self.attack_db < diff {
                self.attack_db = diff;
            }
            (goal, 1.0 - (0.25 / self.attack_db.max(0.5)).powf(1.0 / self.curve.attack_frames))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(level: impl Fn(usize) -> f32, frames: usize) -> (Limiter, Vec<f32>) {
        let mut limiter = Limiter::new(vec![-0.5, 20.0, 0.001, 0.06], 48000.0);
        let x: Vec<f32> = (0..frames).map(|i| level(i) * (i as f32 * 0.13).sin()).collect();
        let (mut l, mut r) = (x.clone(), x);
        for (l, r) in l.chunks_mut(512).zip(r.chunks_mut(512)) {
            limiter.process(l, r);
        }
        assert!(l == r);
        (limiter, l)
    }

    #[test]
    fn comes_to_rest_and_then_only_scales() {
        let (limiter, out) = run(|i| if (48000..52800).contains(&i) { 2.0 } else { 0.5 }, 48000 * 4);
        assert!(limiter.resting());
        let i = 48000 * 4 - 100;
        let expected = 0.5 * ((i - limiter.delay()) as f32 * 0.13).sin() * limiter.total();
        assert!((out[i] - expected).abs() < 1e-7);
        assert!((limiter.total() / limiter.curve.makeup - 1.0).abs() < 1e-4);
    }

    #[test]
    fn holds_the_level_down() {
        let (_, out) = run(|_| 4.0, 48000);
        assert!(out[24000..].iter().all(|x| x.abs() < 1.2));
    }
}
