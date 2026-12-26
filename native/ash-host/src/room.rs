//! Room responses into the engine: an ear pair per azimuth group, normalized
//! like normalize_brir_band, faded, delayed (upstream order) and high-passed.
//! The normalization only scales, so its factor is found alongside and applied
//! last. A custom 4ch WAV/SOFA room (a documented deviation) has two groups,
//! the FL and FR speaker's pair, and every direction takes the nearer one's.

use std::f64::consts::PI;
use std::rc::Rc;

use js_sys::{Float32Array, Float64Array, Math};
use wasm_bindgen::prelude::*;

use crate::core::Core;
use crate::js;
use crate::pool::Workers;
use crate::shared::{self, Kind, RoomArgs};
use crate::state;
use crate::synth::{round_half_even, AZIMS};

pub struct RoomParams {
    pub n_fft: u32,
    pub fade_start_ms: f64,
    pub fade: Rc<Vec<f64>>,
    pub er_delay: i32,
    pub fl_az: f64,
    pub fr_az: f64,
}

/// LF high-pass applied to rooms and HRIR cells (five coefficients per section).
pub struct Hp {
    pub sos: Vec<f64>,
    pub fb: bool,
}

/// What the engine holds for a room.
pub struct RoomHeld {
    pub room: JsValue,
    pub key: String,
    pub group_of_az: Vec<u8>,
    pub groups: u32,
    pub gain: f64,
    /// Half spectra per group for the GPU, if computed.
    pub spectra: Option<Vec<Float32Array>>,
}

pub fn key(room: &JsValue, p: &RoomParams, hp: Option<&Hp>) -> String {
    let custom = js::present(room) && !js::present(&js::get(room, "sectors"));
    let speakers = custom.then_some((p.fl_az, p.fr_az));
    let hp = hp.map(|h| (&h.sos, h.fb));
    format!("{}|{}|{}|{speakers:?}|{hp:?}", p.n_fft, p.fade_start_ms, p.er_delay)
}

/// ASH sector of an azimuth, as ash-toolset.js.
pub fn sector_idx(az_deg: f64, n: u32) -> u32 {
    let az = az_deg.rem_euclid(360.0);
    let at = |edges: &[(f64, bool)]| edges.iter().position(|&(e, incl)| az < e || (incl && az == e));
    if n == 7 {
        if !(15.0..=345.0).contains(&az) {
            return 0;
        }
        return at(&[(60.0, false), (120.0, false), (180.0, false), (240.0, true), (300.0, true)]).map_or(6, |i| i as u32 + 1);
    }
    if n == 5 {
        if !(15.0..=345.0).contains(&az) {
            return 0;
        }
        return at(&[(120.0, false), (180.0, false), (240.0, true)]).map_or(4, |i| i as u32 + 1);
    }
    let nearest = (360 / n.max(1)).max(1) as f64;
    let mut a = round_half_even(az / nearest) * nearest;
    if a >= 360.0 {
        a = 0.0;
    }
    ((a / nearest).floor() as u32).min(n.saturating_sub(1))
}

/// Fade window of the room response, as ash-toolset.js.
pub fn fade_window(n_fft: u32, fade_start_ms: f64, fs: f64) -> Vec<f64> {
    let hann = |m: f64, k: f64| if m <= 1.0 { 1.0 } else { 0.5 - 0.5 * Math::cos((2.0 * PI * k) / (m - 1.0)) };
    let n = n_fft as usize;
    let mut out = vec![0.0; n];
    let start = ((fade_start_ms * 0.95 / 1000.0) * fs).trunc();
    let snap = (n as f64 * 0.9).trunc() as usize;
    // A fade start past the FFT length falls back to the window without one.
    if fade_start_ms > 0.0 && start < n as f64 {
        let start = start as usize;
        out[..start].fill(1.0);
        for j in 0..4000 {
            if let Some(v) = out.get_mut(start + j) {
                *v = hann(8000.0, (4000 + j) as f64);
            }
        }
    } else {
        out[..snap].fill(1.0);
        let size = (snap as f64 - n as f64).abs() * 2.0;
        for (i, v) in out.iter_mut().enumerate().skip(snap) {
            *v = hann(size, size / 2.0 + (i - snap) as f64);
        }
    }
    out
}

/// Factor of normalize_brir_band from the (dB sum, direction count) of each
/// pair.
fn gain(sums: impl Iterator<Item = (f64, f64)>) -> f64 {
    let (sum, dirs) = sums.fold((0.0, 0.0), |(s, n), (sum, count)| (s + sum, n + count));
    if dirs == 0.0 {
        1.0
    } else {
        1.0 / Math::max(1e-12, Math::pow(10.0, sum / dirs / 20.0))
    }
}

/// The part of a fade window between its leading ones and trailing zeros, and
/// where it starts.
fn fade_transition(win: &[f64]) -> (u32, &[f64]) {
    let start = win.iter().position(|&v| v != 1.0).unwrap_or(win.len());
    let end = win.iter().rposition(|&v| v != 0.0).map_or(start, |i| (i + 1).max(start));
    (start as u32, &win[start..end])
}

/// Nearest measured direction, by plain (azimuth, elevation) distance.
fn nearest_direction(positions: &[f64], count: u32, az: f64, el: f64) -> u32 {
    let at = |i: usize| positions.get(i).copied().filter(|v| v.is_finite()).unwrap_or(0.0);
    let distance = |i: usize| {
        let (d_az, d_el) = (at(3 * i) - az, at(3 * i + 1) - el);
        (d_el * d_el + d_az * d_az).sqrt()
    };
    (0..count)
        .map(|i| (i, distance(i as usize)))
        .fold((0, f64::INFINITY), |best, c| if c.1 < best.1 { c } else { best })
        .0
}

fn group_of_azimuths(f: impl Fn(f64) -> u32) -> Vec<u8> {
    (0..AZIMS).map(|a| f(a as f64 * 5.0) as u8).collect()
}

/// The room as `[2][nfft]` pairs, one per azimuth group, zero-padded.
async fn load_pairs(room: &JsValue, p: &RoomParams) -> Result<(Vec<Float32Array>, Vec<u8>), JsValue> {
    let hooks = state::hooks()?;
    js::settle(js::call(&hooks.ensure_room_sectors, std::slice::from_ref(room))?).await?;
    let sofa = js::get(room, "sofa");
    if js::present(&sofa) && !js::present(&js::get(&sofa, "irFlat")) {
        js::settle(js::call(&hooks.ensure_sofa_ir, std::slice::from_ref(&sofa))?).await?;
    }
    let n = p.n_fft;
    let pair = |chs: &[JsValue], src_fs: f64| -> Result<Float32Array, JsValue> {
        let out = Float32Array::new_with_length(2 * n);
        for (c, src) in chs.iter().take(2).enumerate() {
            let mut src = src.clone();
            if js::len(&src) > 0 && src_fs.is_finite() && src_fs != 0.0 && src_fs != 44100.0 {
                src = js::call(&hooks.resample, &[src, src_fs.into(), 44100.0.into()])?;
                if !js::present(&src) {
                    return Err(js::error("ash-core unavailable (room resample)"));
                }
            }
            let take = js::len(&src).min(n);
            out.set(&js::method(&src, "subarray", &[0.into(), take.into()])?, c as u32 * n);
        }
        Ok(out)
    };
    let channels_of = |v: &JsValue| (0..js::len(v)).map(|c| js::at(v, c)).collect::<Vec<_>>();
    let circular = |a: f64, b: f64| {
        let x = (a - b).rem_euclid(360.0);
        x.min(360.0 - x)
    };
    let nearer_speaker = |az: f64| u32::from(circular(az, p.fl_az) > circular(az, p.fr_az));

    let sectors = js::get(room, "sectors");
    let channels = js::get(room, "channels");
    let fs = js::num(room, "fs");
    if js::present(&sectors) && js::len(&sectors) > 0 {
        let pairs = (0..js::len(&sectors))
            .map(|g| pair(&channels_of(&js::at(&sectors, g)), fs))
            .collect::<Result<Vec<_>, _>>()?;
        let groups = pairs.len() as u32;
        return Ok((pairs, group_of_azimuths(|az| sector_idx(az, groups))));
    }
    if js::present(&channels) {
        let ch = |c: u32| {
            let v = js::at(&channels, c);
            if v.is_truthy() {
                v
            } else {
                js::at(&channels, 0)
            }
        };
        let pairs = vec![pair(&[ch(0), ch(1)], fs)?, pair(&[ch(2), ch(3)], fs)?];
        return Ok((pairs, group_of_azimuths(nearer_speaker)));
    }
    let mut pairs = Vec::new();
    if js::present(&sofa) {
        let positions = js::f64_vec(&js::get(&sofa, "sourcePositions"));
        let count = js::num(&sofa, "nMeasurements") as u32;
        let n_recv = js::num(&sofa, "nReceivers") as u32;
        let ir_len = js::num(&sofa, "irLen") as u32;
        let ir = js::get(&sofa, "irFlat");
        for az in [p.fl_az, p.fr_az] {
            let idx = nearest_direction(&positions, count, az, 0.0);
            let chs = (0..2)
                .map(|c: u32| {
                    let base = (idx * n_recv + c.min(n_recv.saturating_sub(1))) * ir_len;
                    let view = js::method(&ir, "subarray", &[base.into(), (base + ir_len).into()])?;
                    let values: Vec<f64> = js::f64_vec(&view).into_iter().map(|v| if v.is_nan() { 0.0 } else { v }).collect();
                    Ok(Float64Array::from(&values[..]).into())
                })
                .collect::<Result<Vec<JsValue>, JsValue>>()?;
            pairs.push(pair(&chs, js::num(&sofa, "fs"))?);
        }
    }
    Ok((pairs, group_of_azimuths(nearer_speaker)))
}

/// The room the engine holds for `key`, with spectra if wanted.
fn held(room: &JsValue, key: &str, spectra: bool) -> Option<Rc<RoomHeld>> {
    state::with(|h| {
        h.held_room
            .as_ref()
            .filter(|r| js::same(&r.room, room) && r.key == key && (r.spectra.is_some() || !spectra))
            .cloned()
    })
}

pub fn is_held(room: &JsValue, key: &str, spectra: bool) -> bool {
    held(room, key, spectra).is_some()
}

/// Put the room (`JsValue::NULL` = none) into the engine, unless it holds it.
pub async fn stage(room: &JsValue, p: &RoomParams, hp: Option<&Hp>, spectra: bool, workers: &Workers) -> Result<Rc<RoomHeld>, JsValue> {
    let key = key(room, p, hp);
    if let Some(r) = held(room, &key, spectra) {
        return Ok(r);
    }
    let (pairs, group_of_az) = if js::present(room) {
        load_pairs(room, p).await?
    } else {
        (Vec::new(), vec![0; AZIMS as usize])
    };
    let n = p.n_fft;
    // The reference direction before the high-pass, taken before the workers
    // get the pairs.
    let sample = pairs.get(group_of_az[6] as usize).map(|pair| pair.slice(0, n).to_vec());
    let done = if pairs.is_empty() {
        Vec::new()
    } else {
        let (fade_start, fade) = fade_transition(&p.fade);
        workers.get()?.filter_rooms(&pairs, fade, fade_start, p.er_delay, hp, spectra).await?
    };
    let gain = gain(done.iter().map(|d| (d.sum_db, d.count)));
    let core = state::core()?;
    let sample = match sample {
        Some(mut sample) => {
            let mut s = core.scratch();
            let ch = s.f32(&sample)?;
            let fade = s.f64(&p.fade)?;
            if core.fade_delay_inplace(ch, n, fade, p.fade.len() as u32, p.er_delay)? == 0 {
                return Err(js::error("ash-core unavailable (room fade/delay)"));
            }
            sample = core.f32(ch, n).to_vec();
            sample.iter_mut().for_each(|v| *v = (*v as f64 * gain) as f32);
            Some(sample)
        }
        None => None,
    };
    let groups = pairs.len() as u32;
    {
        let mut s = core.scratch();
        let group_ptr = s.u8(&group_of_az)?;
        let ptr = core.engine_room_ptr(groups, n, group_ptr, gain)?;
        let out = core.f32(ptr, groups * 2 * n);
        for (g, d) in done.iter().enumerate() {
            out.set(&d.pair, g as u32 * 2 * n);
        }
        if let Some(sample) = &sample {
            core.f32(core.engine_sample_ptr()?, n).copy_from(sample);
        }
    }
    let spectra = spectra
        .then(|| done.into_iter().map(|d| d.spectra.ok_or_else(|| js::error("room spectra missing"))).collect::<Result<Vec<_>, _>>())
        .transpose()?;
    let room_held = Rc::new(RoomHeld { room: room.clone(), key, group_of_az, groups, gain, spectra });
    state::with(|h| h.held_room = Some(room_held.clone()));
    Ok(room_held)
}

/// A room batch on shared memory, straight into the engine.
pub struct SharedRoom {
    room: JsValue,
    key: String,
    group_of_az: Vec<u8>,
    /// (dB sum, direction count) per group.
    sums: u32,
    groups: u32,
    /// Half spectra per group in the core's memory (0 = not wanted).
    pub spec: u32,
}

/// Bytes of one group's half spectra: 32769 complex bins for both ears.
pub const SPECTRA_BYTES: u32 = 16 * 32769;

impl SharedRoom {
    /// Once the batch ran: normalize, and record what the engine holds.
    pub fn groups(&self) -> u32 {
        self.groups
    }

    pub fn finish(self, core: &Core) -> Result<Rc<RoomHeld>, JsValue> {
        let sums = core.f64(self.sums, 2 * self.groups).to_vec();
        let gain = gain(sums.chunks_exact(2).map(|s| (s[0], s[1])));
        core.engine_room_gain(gain)?;
        let spectra = (self.spec != 0).then(|| {
            (0..self.groups).map(|g| core.f32(self.spec + g * SPECTRA_BYTES, SPECTRA_BYTES / 4)).collect()
        });
        let held = Rc::new(RoomHeld { room: self.room, key: self.key, group_of_az: self.group_of_az, groups: self.groups, gain, spectra });
        state::with(|h| h.held_room = Some(held.clone()));
        Ok(held)
    }
}

/// Post the room jobs for `run_jobs`, or None if the room needs the message
/// path.
pub fn post_shared(core: &Core, ctl: u32, room: &JsValue, p: &RoomParams, hp: Option<&Hp>, spectra: bool) -> Result<Option<SharedRoom>, JsValue> {
    let src = state::with(|h| h.room_source(core, room))?;
    if src == 0 {
        return Ok(None);
    }
    let sectors = js::get(room, "sectors");
    let groups = js::len(&sectors);
    let src_len = js::len(&js::at(&js::at(&sectors, 0), 0));
    let group_of_az = group_of_azimuths(|az| sector_idx(az, groups));
    let (fade_start, fade) = fade_transition(&p.fade);
    let sos = hp.map_or(&[][..], |h| &h.sos);
    let buffer = |name: &'static str, bytes: u32| state::with(|h| h.own.get(core, name, bytes.max(8)));

    let group_ptr = buffer("roomGroups", AZIMS)?;
    core.u8(group_ptr, AZIMS).copy_from(&group_of_az);
    let dst = core.engine_room_alloc(groups, p.n_fft, group_ptr)?;
    let sums = buffer("roomSums", 16 * groups)?;
    core.f64(sums, 2 * groups).fill(0.0, 0, 2 * groups);
    let fade_ptr = buffer("roomFade", 8 * fade.len() as u32)?;
    core.f64(fade_ptr, fade.len() as u32).copy_from(fade);
    let sos_ptr = buffer("roomSos", 8 * sos.len() as u32)?;
    core.f64(sos_ptr, sos.len() as u32).copy_from(sos);
    let spec = if spectra { buffer("roomSpectra", groups * SPECTRA_BYTES)? } else { 0 };
    let args = RoomArgs {
        src,
        src_len,
        n_fft: p.n_fft,
        dst,
        spec,
        sample: core.engine_sample_ptr()?,
        sample_group: group_of_az[6] as u32,
        sums,
        fade: fade_ptr,
        fade_len: fade.len() as u32,
        fade_start,
        delay: p.er_delay as u32,
        sos: sos_ptr,
        n_sec: sos.len() as u32 / 5,
        fb: u32::from(hp.is_some_and(|h| h.fb)),
    };
    let pages = (js::num(&core.buffer(), "byteLength") / 65536.0) as u32;
    shared::post_jobs(&state::ctl_view(core, ctl), Kind::Room, args.words(), groups, pages)?;
    Ok(Some(SharedRoom { room: room.clone(), key: key(room, p, hp), group_of_az, sums, groups, spec }))
}

#[cfg(test)]
mod tests {
    use super::{fade_transition, sector_idx};

    /// The if-chains of ash-toolset.js `ashRoomSectorIdx`.
    fn reference(az: u32, n: u32) -> u32 {
        match n {
            7 => match az {
                _ if az < 15 || az > 345 => 0,
                _ if az < 60 => 1,
                _ if az < 120 => 2,
                _ if az < 180 => 3,
                _ if az <= 240 => 4,
                _ if az <= 300 => 5,
                _ => 6,
            },
            5 => match az {
                _ if az < 15 || az > 345 => 0,
                _ if az < 120 => 1,
                _ if az < 180 => 2,
                _ if az <= 240 => 3,
                _ => 4,
            },
            _ => unreachable!(),
        }
    }

    #[test]
    fn sectors_match_the_toolset() {
        for n in [5, 7] {
            for az in 0..360 {
                assert_eq!(sector_idx(az as f64, n), reference(az, n), "az {az} of {n}");
            }
        }
        assert_eq!(sector_idx(-30.0, 7), sector_idx(330.0, 7));
    }

    #[test]
    fn fade_transition_keeps_the_ramp() {
        assert_eq!(fade_transition(&[1.0, 1.0, 0.5, 0.0, 0.25, 0.0, 0.0]), (2, &[0.5, 0.0, 0.25][..]));
        assert_eq!(fade_transition(&[1.0, 1.0]), (2, &[][..]));
    }
}
