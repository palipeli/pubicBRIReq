//! What a recording of the player gets: the blocks that were heard, before
//! volume, EQ and effects.

use crate::player::BLOCK;

/// Samples per piece.
pub const PIECE: usize = BLOCK;
/// Fades at a cut, as js/worklet.js makes them: 12 ms.
const FADE_S: f64 = 0.012;

pub struct Tape {
    planes: [Vec<f32>; 2],
    fade: usize,
    /// The seek or track the last block belongs to.
    epoch: Option<u32>,
    gain: f32,
    /// Reached over the next block, so a change does not click.
    target: f32,
}

impl Tape {
    pub fn new(rate: u32, gain: f32) -> Self {
        let fade = (FADE_S * f64::from(rate)) as usize;
        let planes = std::array::from_fn(|_| Vec::with_capacity(PIECE + BLOCK));
        Self { planes, fade: fade.clamp(1, BLOCK), epoch: None, gain, target: gain }
    }

    pub fn set_gain(&mut self, gain: f32) {
        self.target = gain;
    }

    /// Add a block, which `fill` copies in per ear.
    pub fn push(&mut self, epoch: u32, mut fill: impl FnMut(usize, &mut [f32])) {
        let cut = self.epoch.replace(epoch) != Some(epoch);
        if cut {
            self.fade_out();
        }
        let (from, step) = (self.gain, (self.target - self.gain) / BLOCK as f32);
        for (ear, plane) in self.planes.iter_mut().enumerate() {
            let start = plane.len();
            plane.resize(start + BLOCK, 0.0);
            let block = &mut plane[start..];
            fill(ear, block);
            if step != 0.0 {
                block.iter_mut().enumerate().for_each(|(i, s)| *s *= from + step * (i + 1) as f32);
            } else if from != 1.0 {
                block.iter_mut().for_each(|s| *s *= from);
            }
            if cut {
                let fade = self.fade as f32;
                block[..self.fade].iter_mut().enumerate().for_each(|(i, s)| *s *= i as f32 / fade);
            }
        }
        self.gain = self.target;
    }

    fn fade_out(&mut self) {
        for plane in &mut self.planes {
            let n = plane.len().min(self.fade);
            plane.iter_mut().rev().take(n).enumerate().for_each(|(i, s)| *s *= i as f32 / n as f32);
        }
    }

    /// Give a full piece to `send`. The end stays here: it may have to fade.
    pub fn drain(&mut self, send: impl FnOnce([&[f32]; 2])) {
        if self.planes[0].len() >= PIECE + self.fade {
            send([&self.planes[0][..PIECE], &self.planes[1][..PIECE]]);
            self.planes.iter_mut().for_each(|p| drop(p.drain(..PIECE)));
        }
    }

    pub fn finish(mut self, send: impl FnOnce([&[f32]; 2])) {
        self.fade_out();
        if !self.planes[0].is_empty() {
            send([&self.planes[0], &self.planes[1]]);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(gain: f32, blocks: &[(u32, f32)], change: Option<(usize, f32)>) -> [Vec<f32>; 2] {
        let (mut tape, mut out) = (Tape::new(48_000, gain), [vec![], vec![]]);
        let mut keep = |p: [&[f32]; 2]| (0..2).for_each(|e| out[e].extend_from_slice(p[e]));
        for (i, &(epoch, level)) in blocks.iter().enumerate() {
            if let Some((_, g)) = change.filter(|c| c.0 == i) {
                tape.set_gain(g);
            }
            tape.push(epoch, |ear, b| b.fill(if ear == 0 { level } else { -level }));
            tape.drain(&mut keep);
        }
        tape.finish(&mut keep);
        out
    }

    #[test]
    fn every_sample_once_and_untouched_between_the_fades() {
        let blocks: Vec<_> = (0..23).map(|i| (1, 1.0 + i as f32)).collect();
        let [l, r] = run(1.0, &blocks, None);
        assert_eq!(l.len(), 23 * BLOCK);
        assert!((576..l.len() - 576).all(|i| l[i] == 1.0 + (i / BLOCK) as f32 && r[i] == -l[i]));
        assert_eq!((l[0], *l.last().unwrap()), (0.0, 0.0));
    }

    #[test]
    fn cuts_and_gain_changes_do_not_click() {
        let steps = |v: &[f32]| v.windows(2).map(|w| (w[1] - w[0]).abs()).fold(0.0, f32::max);
        // Cuts right after a piece went out, and within one.
        for at in 1..12 {
            let blocks: Vec<_> = (0..12).map(|i| if i < at { (1, 1.0) } else { (2, -1.0) }).collect();
            let [l, _] = run(1.0, &blocks, None);
            assert_eq!(l.len(), 12 * BLOCK);
            assert!(steps(&l) < 0.0021, "{at}: {}", steps(&l));
        }
        let [l, _] = run(1.0, &[(1, 1.0); 6], Some((3, 0.25)));
        assert!(steps(&l) < 0.0021);
        assert_eq!((l[3 * BLOCK - 1], l[5 * BLOCK]), (1.0, 0.25));
        assert!(run(1.0, &[], None)[0].is_empty());
    }
}
