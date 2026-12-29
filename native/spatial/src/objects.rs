//! Decoded object positions over time, for the visualiser: which objects sound
//! at a moment, where they are, and how large to draw them.

use std::collections::BTreeMap;

use crate::layouts::{is_lfe, UNIVERSE};

/// Values per position record of the OpenJOC bridge: object, start sample,
/// ramp samples, x, y, z, active, linear gain.
pub const STRIDE: usize = 8;

#[derive(Clone, Copy)]
struct Update {
    start: f64,
    ramp: f64,
    at: [f32; 3],
    active: bool,
    gain_db: f32,
}

#[derive(Default)]
struct Track {
    updates: Vec<Update>,
    /// When it was last shown, its size and its usual level.
    last: Option<(f64, f32, f32)>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Dot {
    pub object: u32,
    /// Right, front, up; the walls are at 1.
    pub at: [f32; 3],
    /// 0 to 1.
    pub size: f32,
}

pub struct Objects {
    tracks: BTreeMap<u32, Track>,
    /// Per decoder channel: its direction and whether it is an LFE.
    towards: Vec<[f32; 3]>,
    lfe: Vec<bool>,
    rate: f64,
    /// Session sample of the decoder and the stream sample it belongs to.
    origin: Option<f64>,
    base: f64,
}

impl Objects {
    /// `slots` are the universe slots of the decoder's channels, in order.
    pub fn new(rate: f64, slots: &[usize]) -> Self {
        let towards = slots
            .iter()
            .map(|&u| {
                let (az, el) = (UNIVERSE[u].az.to_radians(), UNIVERSE[u].el.to_radians());
                [(az.sin() * el.cos()) as f32, (az.cos() * el.cos()) as f32, el.sin() as f32]
            })
            .collect();
        let lfe = slots.iter().map(|&u| is_lfe(u)).collect();
        Self { tracks: BTreeMap::new(), towards, lfe, rate, origin: None, base: 0.0 }
    }

    /// Decoding restarts at stream sample `base`.
    pub fn reset(&mut self, base: f64) {
        self.tracks.clear();
        self.origin = None;
        self.base = base;
    }

    pub fn push(&mut self, records: &[f64]) {
        for r in records.chunks_exact(STRIDE) {
            let origin = *self.origin.get_or_insert(r[1]);
            self.tracks.entry(r[0] as u32).or_default().updates.push(Update {
                start: self.base + r[1] - origin,
                ramp: r[2],
                // Room cube (left to right, front to back, floor to ceiling).
                at: [(r[3] as f32 - 0.5) * 2.0, (0.5 - r[4] as f32) * 2.0, r[5] as f32 * 0.8],
                active: r[6] > 0.5,
                gain_db: if r[7] > 0.0 { 20.0 * (r[7] as f32).log10() } else { -60.0 },
            });
        }
    }

    /// The objects sounding at stream sample `now`. `peaks` are the speakers'
    /// levels there: an object is drawn by the energy in its direction, relative
    /// to its own recent level.
    pub fn at(&mut self, now: f64, peaks: &[f32], dots: &mut Vec<Dot>) {
        dots.clear();
        for (&object, track) in &mut self.tracks {
            let Some(index) = track.updates.iter().rposition(|u| u.start <= now) else { continue };
            // Keep the update being ramped from.
            let index = if index > 1 {
                track.updates.drain(..index - 1);
                1
            } else {
                index
            };
            let to = track.updates[index];
            if !to.active {
                continue;
            }
            let from = track.updates[index.saturating_sub(1)];
            let t = if to.ramp > 0.0 { ((now - to.start) / to.ramp).clamp(0.0, 1.0) as f32 } else { 1.0 };
            let mix = |a: f32, b: f32| a + (b - a) * t;
            let at: [f32; 3] = std::array::from_fn(|i| mix(from.at[i], to.at[i]));
            let gain = 10f32.powf(mix(from.gain_db, to.gain_db) / 40.0).min(2.5);
            let level = level(&self.towards, &self.lfe, at, peaks) * gain;
            let (last, size, usual) = track.last.unwrap_or((now, 0.0, level));
            let dt = ((now - last) / self.rate).clamp(0.0, 1.0) as f32;
            let usual = if usual > 0.0 { usual + (level - usual) * (1.0 - (-dt / 1.5).exp()) } else { level };
            let target = if level > 0.0 { (0.55 * (level / usual.max(0.03)).powf(0.6)).min(1.0) } else { 0.0 };
            let size = target.max(size * (-dt / 0.12).exp());
            track.last = Some((now, size, usual));
            dots.push(Dot { object, at, size: size.powf(0.6) });
        }
    }
}

/// Level of the speakers around a direction.
fn level(towards: &[[f32; 3]], lfe: &[bool], at: [f32; 3], peaks: &[f32]) -> f32 {
    let length = at.iter().map(|v| v * v).sum::<f32>().sqrt();
    if length == 0.0 {
        return 0.0;
    }
    let (mut sum, mut weights) = (0.0, 0.0);
    for (speaker, (&to, &peak)) in towards.iter().zip(peaks).enumerate() {
        let dot = to.iter().zip(at).map(|(a, b)| a * b).sum::<f32>() / length;
        if !lfe[speaker] && dot > 0.0 {
            let w = dot.powi(8);
            sum += w * peak * peak;
            weights += w;
        }
    }
    if weights == 0.0 { 0.0 } else { (sum / weights).sqrt() / 0.7 }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn record(object: f64, start: f64, ramp: f64, x: f64, active: f64, gain: f64) -> [f64; STRIDE] {
        [object, start, ramp, x, 0.0, 0.0, active, gain]
    }

    fn objects() -> Objects {
        let slots: Vec<usize> = crate::layouts::by_name("7.1.4").unwrap().channels.iter().map(|&u| u as usize).collect();
        Objects::new(48000.0, &slots)
    }

    #[test]
    fn follows_ramps_from_the_stream_position() {
        let mut o = objects();
        // Decoding restarted at 96000; the decoder's own clock says 5000.
        o.reset(96000.0);
        o.push(&[record(3.0, 5000.0, 0.0, 0.0, 1.0, 1.0), record(3.0, 6000.0, 1000.0, 1.0, 1.0, 1.0)].concat());
        let (peaks, mut dots) = (vec![0.5; 12], Vec::new());
        o.at(95999.0, &peaks, &mut dots);
        assert!(dots.is_empty());
        for (now, x) in [(96000.0, -1.0), (97500.0, 0.0), (99000.0, 1.0)] {
            o.at(now, &peaks, &mut dots);
            assert_eq!(dots.len(), 1);
            assert!((dots[0].at[0] - x).abs() < 1e-6 && dots[0].at[1] == 1.0, "{dots:?}");
            assert!(dots[0].size > 0.0 && dots[0].size <= 1.0);
        }
    }

    #[test]
    fn inactive_and_quiet_objects() {
        let mut o = objects();
        o.push(&[record(0.0, 0.0, 0.0, 0.0, 0.0, 1.0), record(1.0, 0.0, 0.0, 0.5, 1.0, 1.0)].concat());
        let mut dots = Vec::new();
        o.at(10.0, &[0.0; 12], &mut dots);
        assert_eq!(dots, [Dot { object: 1, at: [0.0, 1.0, 0.0], size: 0.0 }]);
        // The centre speaker alone moves an object in front.
        let mut peaks = [0.0; 12];
        peaks[2] = 0.7;
        o.at(2000.0, &peaks, &mut dots);
        assert!(dots[0].size > 0.6);
    }

    #[test]
    fn old_updates_are_dropped() {
        let mut o = objects();
        for i in 0..500 {
            o.push(&record(0.0, f64::from(i) * 1536.0, 0.0, 0.5, 1.0, 1.0));
        }
        o.at(499.0 * 1536.0, &[0.1; 12], &mut Vec::new());
        assert_eq!(o.tracks[&0].updates.len(), 2);
    }
}
