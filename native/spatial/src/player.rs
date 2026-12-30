//! One playing track: access units in, stereo blocks at the output rate out.

use std::collections::VecDeque;
use std::ops::Range;

use crate::fold::Fold;
use crate::layouts::SLOTS;
use crate::media::UNIT;
use crate::objects::{Dot, Objects};
use crate::resample::Resampler;

/// Samples per ear of an output block, and of a fold block: 171 ms at 48 kHz.
/// Gains and speaker sets apply from the next one on.
pub const BLOCK: usize = 8192;
/// Moments per block that the visualiser gets.
pub const FRAMES: usize = 4;
const STEP: usize = BLOCK / FRAMES;
/// Blocks decoded at once, 1.4 s. Decoding is most of the work, and in few long
/// bursts it takes half the CPU time: the core clocks up and its caches are warm.
const AHEAD: usize = 8;
/// Room for them, a rest of less than a block and the last unit.
const STOCK: usize = (AHEAD + 2) * BLOCK;
/// Units decoded before a seek target, for the decoder's overlap and filters.
const PREROLL: u64 = 2;

/// Interleaved PCM of one or more decoded units.
pub trait Decoder {
    /// Forget the stream; the next unit starts a new one.
    fn reset(&mut self) -> Result<(), String>;
    fn unit(&mut self, index: usize, pcm: &mut Vec<f32>) -> Result<(), String>;
    /// The rest after the last unit.
    fn flush(&mut self, pcm: &mut Vec<f32>) -> Result<(), String>;
    /// Object position records since the last call.
    fn positions(&mut self, records: &mut Vec<f64>);
    /// Samples by which the output trails the input.
    fn latency(&self) -> u64;
    /// The speaker slot of every channel.
    fn slots(&self) -> &[usize];
}

/// What the player shows at one moment. `speakers` are per universe slot,
/// zero for slots the layout does not feed.
#[derive(Clone, Debug)]
pub struct Frame {
    pub seconds: f64,
    pub speakers: [f32; SLOTS],
    pub dots: Vec<Dot>,
}

impl Default for Frame {
    fn default() -> Self {
        Self { seconds: 0.0, speakers: [0.0; SLOTS], dots: Vec::new() }
    }
}

pub struct Player<D> {
    pub decoder: D,
    units: usize,
    rate: u32,
    fold: Fold,
    /// The next speaker set, faded in over one block.
    next: Option<Fold>,
    /// Decoder channels, in fold order.
    channels: usize,
    gains: Vec<f32>,
    resampler: Option<Resampler>,
    pub objects: Objects,
    unit: usize,
    flushed: bool,
    /// Decoded samples to drop: preroll, seek offset and latency.
    skip: u64,
    /// Blocks of reverberation left after the last input.
    tail: usize,
    /// Stream sample at the start of `ready`.
    at: u64,
    /// Decoded sound per speaker, `STOCK` samples each, and the part of them
    /// that is not folded yet.
    stock: Vec<f32>,
    ready: Range<usize>,
    /// The block being folded, planar.
    input: Vec<f32>,
    out: [Vec<f32>; 2],
    output_rate: u32,
    /// Stream time of the last start, and samples per ear given out since.
    start: f64,
    given: u64,
    /// Moments of the stream not given out yet, and the one before them.
    moments: VecDeque<Frame>,
    /// Reused buffers.
    pcm: Vec<f32>,
    records: Vec<f64>,
    folded: [Vec<f32>; 4],
}

/// Highest absolute sample (8-wide SIMD128 on wasm32).
fn peak(samples: &[f32]) -> f32 {
    #[cfg(all(target_arch = "wasm32", target_feature = "simd128"))]
    unsafe {
        use core::arch::wasm32::*;
        let p = samples.as_ptr();
        let n = samples.len();
        let mut m0 = f32x4_splat(0.0);
        let mut m1 = f32x4_splat(0.0);
        let mut i = 0;
        while i + 8 <= n {
            m0 = f32x4_pmax(m0, f32x4_abs(v128_load(p.add(i) as *const v128)));
            m1 = f32x4_pmax(m1, f32x4_abs(v128_load(p.add(i + 4) as *const v128)));
            i += 8;
        }
        let m = f32x4_pmax(m0, m1);
        let m = f32x4_pmax(m, i32x4_shuffle::<2, 3, 0, 1>(m, m));
        let m = f32x4_pmax(m, i32x4_shuffle::<1, 0, 3, 2>(m, m));
        let mut best = f32x4_extract_lane::<0>(m);
        while i < n {
            best = best.max((*p.add(i)).abs());
            i += 1;
        }
        return best;
    }
    #[cfg(not(all(target_arch = "wasm32", target_feature = "simd128")))]
    samples.iter().fold(0.0, |p, v| p.max(v.abs()))
}

impl<D: Decoder> Player<D> {
    pub fn new(decoder: D, units: usize, rate: u32, output_rate: u32, fold: Fold, gains: Vec<f32>) -> Self {
        let channels = decoder.slots().len();
        let objects = Objects::new(f64::from(rate), decoder.slots());
        Self {
            decoder,
            units,
            rate,
            fold,
            next: None,
            channels,
            gains,
            resampler: (rate != output_rate).then(|| Resampler::new(rate, output_rate)),
            objects,
            unit: 0,
            flushed: false,
            skip: 0,
            tail: 0,
            at: 0,
            stock: vec![0.0; channels * STOCK],
            ready: 0..0,
            input: vec![0.0; channels * BLOCK],
            out: Default::default(),
            output_rate,
            start: 0.0,
            given: 0,
            moments: VecDeque::new(),
            pcm: Vec::new(),
            records: Vec::new(),
            folded: std::array::from_fn(|_| vec![0.0; BLOCK]),
        }
    }

    pub fn set_gains(&mut self, gains: &[f32]) {
        if gains.len() == self.channels {
            self.gains.copy_from_slice(gains);
            self.fold.set_gains(gains);
        }
    }

    pub fn set_fold(&mut self, mut fold: Fold) {
        fold.set_gains(&self.gains);
        fold.reset();
        self.next = Some(fold);
    }

    pub fn seek(&mut self, seconds: f64) -> Result<(), String> {
        let last = (self.units as u64 * UNIT).saturating_sub(1);
        let target = ((seconds.max(0.0) * f64::from(self.rate)).round() as u64).min(last);
        let unit = (target / UNIT).saturating_sub(PREROLL);
        self.decoder.reset()?;
        if let Some(next) = self.next.take() {
            self.fold = next;
        }
        self.fold.set_gains(&self.gains);
        self.fold.reset();
        if let Some(r) = &mut self.resampler {
            r.reset();
        }
        self.objects.reset((unit * UNIT) as f64);
        self.unit = unit as usize;
        self.flushed = false;
        self.skip = target - unit * UNIT + self.decoder.latency();
        self.tail = self.fold.partitions();
        self.at = target;
        self.ready = 0..0;
        self.out.iter_mut().for_each(Vec::clear);
        (self.start, self.given) = (target as f64 / f64::from(self.rate), 0);
        self.moments.clear();
        Ok(())
    }

    /// Decode the next unit into the stock.
    fn decode(&mut self) -> Result<(), String> {
        self.pcm.clear();
        if self.unit < self.units {
            self.decoder.unit(self.unit, &mut self.pcm)?;
            self.unit += 1;
        } else {
            self.decoder.flush(&mut self.pcm)?;
            self.flushed = true;
        }
        self.records.clear();
        self.decoder.positions(&mut self.records);
        self.objects.push(&self.records);
        let slots = self.decoder.slots();
        let frames = self.pcm.len() / slots.len().max(1);
        let skip = self.skip.min(frames as u64) as usize;
        self.skip -= skip as u64;
        let n = frames - skip;
        if self.ready.end + n > STOCK {
            return Err("The decoder returned more sound than expected.".into());
        }
        // Cache-friendly tiled deinterleave: reads `self.pcm` once in 64-frame tiles
        // instead of rescanning the entire interleaved buffer `channels` times.
        let ch = slots.len();
        let src = &self.pcm[skip * ch..][..n * ch];
        let base = self.ready.end;
        const CHUNK: usize = 64;
        for tile in (0..n).step_by(CHUNK) {
            let len = (n - tile).min(CHUNK);
            let tile_src = &src[tile * ch..(tile + len) * ch];
            for channel in 0..ch {
                let dst = &mut self.stock[channel * STOCK + base + tile..][..len];
                for (f, d) in dst.iter_mut().enumerate() {
                    *d = tile_src[f * ch + channel];
                }
            }
        }
        self.ready.end += n;
        Ok(())
    }

    /// Have at least `samples` in stock, as far as the track goes.
    fn stock_up(&mut self, samples: usize) -> Result<(), String> {
        if self.ready.len() >= samples || self.flushed {
            return Ok(());
        }
        for stock in self.stock.chunks_exact_mut(STOCK) {
            stock.copy_within(self.ready.clone(), 0);
        }
        self.ready = 0..self.ready.len();
        while self.ready.len() < samples && !self.flushed {
            self.decode()?;
        }
        Ok(())
    }

    /// Decode the next blocks if the next one is not there yet. Called when
    /// nothing waits for sound, since it takes a while.
    pub fn prepare(&mut self) -> Result<(), String> {
        if self.ready.len() < BLOCK { self.stock_up(AHEAD * BLOCK) } else { Ok(()) }
    }

    /// Take a block out of the stock. False once nothing is left.
    fn fill(&mut self) -> Result<bool, String> {
        self.stock_up(BLOCK)?;
        let n = self.ready.len().min(BLOCK);
        for (input, stock) in self.input.chunks_exact_mut(BLOCK).zip(self.stock.chunks_exact(STOCK)) {
            input[..n].copy_from_slice(&stock[self.ready.start..][..n]);
            input[n..].fill(0.0);
        }
        self.ready.start += n;
        if n == 0 {
            self.tail = self.tail.saturating_sub(1);
            return Ok(self.tail > 0);
        }
        Ok(true)
    }

    /// The next block and what to show at its quarters, or `None` after the end
    /// of the track.
    pub fn render(&mut self, left: &mut [f32], right: &mut [f32]) -> Result<Option<[Frame; FRAMES]>, String> {
        while self.out[0].len() < BLOCK {
            if !self.fill()? {
                if self.out[0].is_empty() {
                    return Ok(None);
                }
                self.out.iter_mut().for_each(|o| o.resize(BLOCK, 0.0));
                break;
            }
            let [l, r, l2, r2] = &mut self.folded;
            self.fold.process(&self.input, l, r);
            if let Some(mut next) = self.next.take() {
                next.process(&self.input, l2, r2);
                for (from, to) in [(l, l2), (r, r2)] {
                    for (i, (from, to)) in from.iter_mut().zip(to).enumerate() {
                        *from += (*to - *from) * ((i + 1) as f32 / BLOCK as f32);
                    }
                }
                self.tail = self.tail.max(next.partitions());
                self.fold = next;
            }
            let [l, r, ..] = &self.folded;
            match &mut self.resampler {
                Some(resampler) => resampler.process([l, r], &mut self.out),
                None => {
                    self.out[0].extend_from_slice(l);
                    self.out[1].extend_from_slice(r);
                }
            }
            for step in 0..FRAMES {
                let at = self.at + (step * STEP) as u64;
                // No layout has more than 24 channels.
                let mut peaks = [0.0f32; 24];
                for c in 0..self.channels {
                    peaks[c] = peak(&self.input[c * BLOCK + step * STEP..][..STEP]);
                }
                let mut speakers = [0.0f32; SLOTS];
                for (c, &u) in self.decoder.slots().iter().enumerate() {
                    speakers[u] = peaks[c];
                }
                let mut frame = Frame { seconds: at as f64 / f64::from(self.rate), speakers, dots: Vec::new() };
                self.objects.at(at as f64 + (STEP / 2) as f64, &peaks[..self.channels], &mut frame.dots);
                self.moments.push_back(frame);
            }
            self.at += BLOCK as u64;
        }
        for (out, block) in self.out.iter_mut().zip([&mut *left, &mut *right]) {
            block.copy_from_slice(&out[..BLOCK]);
            out.drain(..BLOCK);
        }
        let shown = std::array::from_fn(|step| {
            let heard = self.given + (step * STEP) as u64;
            // Half a sample of tolerance for the division.
            let now = self.start + (heard as f64 + 0.5) / f64::from(self.output_rate);
            while self.moments.get(1).is_some_and(|m| m.seconds <= now) {
                self.moments.pop_front();
            }
            self.moments.front().cloned().unwrap_or_default()
        });
        self.given += BLOCK as u64;
        Ok(Some(shown))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Channel 0 carries the sample number, `LATENCY` samples late, as OpenJOC does.
    struct Ramp {
        slots: Vec<usize>,
        next: Option<u64>,
        expected: Option<usize>,
        units: usize,
    }
    const LATENCY: u64 = 609;
    const SCALE: f32 = 1.0 / 1048576.0;

    impl Ramp {
        fn emit(&mut self, samples: u64, pcm: &mut Vec<f32>) {
            let next = self.next.as_mut().unwrap();
            for _ in 0..samples {
                let value = next.checked_sub(LATENCY).map_or(0.0, |v| v as f32 * SCALE);
                pcm.extend([value, 0.0]);
                *next += 1;
            }
        }
    }

    impl Decoder for Ramp {
        fn reset(&mut self) -> Result<(), String> {
            (self.next, self.expected) = (None, None);
            Ok(())
        }
        fn unit(&mut self, index: usize, pcm: &mut Vec<f32>) -> Result<(), String> {
            assert!(index < self.units && self.expected.is_none_or(|e| e == index));
            self.expected = Some(index + 1);
            self.next.get_or_insert(index as u64 * UNIT);
            self.emit(UNIT, pcm);
            Ok(())
        }
        fn flush(&mut self, pcm: &mut Vec<f32>) -> Result<(), String> {
            self.emit(LATENCY, pcm);
            Ok(())
        }
        fn positions(&mut self, _: &mut Vec<f64>) {}
        fn latency(&self) -> u64 {
            LATENCY
        }
        fn slots(&self) -> &[usize] {
            &self.slots
        }
    }

    fn player(units: usize, output_rate: u32, taps: usize) -> Player<Ramp> {
        // Every channel straight to the left ear.
        let mut irs = vec![0.0; 2 * 2 * taps];
        (0..2).for_each(|s| irs[s * 2 * taps] = 1.0);
        let decoder = Ramp { slots: vec![0, 1], next: None, expected: None, units };
        Player::new(
            decoder,
            units,
            48000,
            output_rate,
            Fold::new(BLOCK, 48000.0, &irs, taps, 2, usize::MAX, &[]).unwrap(),
            vec![1.0; 2],
        )
    }

    fn play(p: &mut Player<Ramp>) -> (Vec<f32>, Vec<Frame>) {
        let (mut l, mut r) = (vec![0.0; BLOCK], vec![0.0; BLOCK]);
        let (mut out, mut frames) = (Vec::new(), Vec::new());
        while let Some(shown) = p.render(&mut l, &mut r).unwrap() {
            out.extend_from_slice(&l);
            frames.extend(shown);
            assert!(r.iter().all(|v| v.abs() < 1e-6));
            if frames.len() % 3 != 0 {
                p.prepare().unwrap();
            }
        }
        (out, frames)
    }

    #[test]
    fn seeks_to_the_sample_and_plays_to_the_end() {
        let mut p = player(40, 48000, 4);
        for seconds in [0.0, 0.01, 0.5, 1.0, 1.279] {
            p.seek(seconds).unwrap();
            let first = (seconds * 48000.0f64).round() as usize;
            let (out, frames) = play(&mut p);
            let left = 40 * UNIT as usize - first;
            assert!(out.len() >= left && out.len() < left + 2 * BLOCK);
            for (i, frame) in frames.iter().enumerate().take(left / STEP) {
                assert!((frame.seconds - (first + i * STEP) as f64 / 48000.0).abs() < 1e-9);
            }
            for (i, v) in out.iter().enumerate() {
                let want = if i < left { (first + i) as f32 * SCALE } else { 0.0 };
                assert!((v - want).abs() < 1e-5, "from {seconds}: sample {i} is {v}, not {want}");
            }
        }
        p.seek(99.0).unwrap();
        assert!(play(&mut p).0.len() <= 2 * BLOCK);
    }

    #[test]
    fn other_output_rate_and_speaker_set() {
        let mut p = player(90, 44100, 4);
        p.seek(0.2).unwrap();
        let (mut l, mut r) = (vec![0.0; BLOCK], vec![0.0; BLOCK]);
        for block in 0..12 {
            let shown = p.render(&mut l, &mut r).unwrap().unwrap();
            for (step, frame) in shown.iter().enumerate() {
                let late = 0.2 + (block * BLOCK + step * STEP) as f64 / 44100.0 - frame.seconds;
                assert!((-1e-4..STEP as f64 / 48000.0).contains(&late), "block {block}: {late}");
            }
            if block == 5 {
                let mut irs = vec![0.0; 2 * 2 * 5000];
                (0..2).for_each(|s| irs[s * 2 * 5000] = 1.0);
                p.set_fold(Fold::new(BLOCK, 48000.0, &irs, 5000, 2, usize::MAX, &[]).unwrap());
            }
            for i in (0..BLOCK).skip(if block == 0 { 200 } else { 0 }) {
                let want = (9600.0 + (block * BLOCK + i) as f32 * 48000.0 / 44100.0) * SCALE;
                assert!((l[i] - want).abs() < 1e-4, "block {block}, sample {i}: {} not {want}", l[i]);
            }
        }
    }
}
