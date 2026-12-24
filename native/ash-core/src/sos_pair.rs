//! Two-channel SOS cascades for WASM SIMD128: one channel per f64x2 lane and
//! all sections fused into one pass. Every lane performs the same f64
//! operations (and per-section f32 rounding) as the scalar kernels in
//! `dsp.rs`, so results are bit-identical (up to the sign of zeros).

use core::arch::wasm32::*;

use crate::dsp::sos_zi_steady;

const MAX_SECTIONS: usize = 8;
/// Interleaved scratch cap for `filter_sparse_pair`, in samples per channel.
const SPARSE_CAP: usize = 32768;
const BLOCK: usize = 64;

#[derive(Clone, Copy)]
struct Section {
    b0: v128,
    b1: v128,
    b2: v128,
    a1: v128,
    a2: v128,
    z1: v128,
    z2: v128,
}

impl Section {
    #[inline(always)]
    unsafe fn step(&mut self, x: v128) -> v128 {
        let y = f64x2_add(f64x2_mul(self.b0, x), self.z1);
        self.z1 = f64x2_add(f64x2_sub(f64x2_mul(self.b1, x), f64x2_mul(self.a1, y)), self.z2);
        self.z2 = f64x2_sub(f64x2_mul(self.b2, x), f64x2_mul(self.a2, y));
        y
    }
}

/// Load sections with steady-state memory for initial inputs `x0` (zeros = none).
fn sections(sos: &[f64], x0: [f32; 2]) -> Vec<Section> {
    let zi = x0.map(|x| sos_zi_steady(sos, x as f64));
    sos.chunks_exact(5)
        .enumerate()
        .map(|(i, c)| Section {
            b0: f64x2_splat(c[0]),
            b1: f64x2_splat(c[1]),
            b2: f64x2_splat(c[2]),
            a1: f64x2_splat(c[3]),
            a2: f64x2_splat(c[4]),
            z1: f64x2(zi[0][i].0, zi[1][i].0),
            z2: f64x2(zi[0][i].1, zi[1][i].1),
        })
        .collect()
}

/// Run one interleaved sample through the cascade in place.
#[inline(always)]
unsafe fn cascade(p: *mut f32, secs: &mut [Section]) {
    let mut v = v128_load64_zero(p as *const u64);
    for s in secs.iter_mut() {
        v = f32x4_demote_f64x2_zero(s.step(f64x2_promote_low_f32x4(v)));
    }
    v128_store64_lane::<0>(v, p as *mut u64);
}

#[inline(always)]
unsafe fn run<const NSEC: usize>(p: *mut f32, range: (usize, usize), backward: bool, secs: &mut [Section]) {
    let mut s = [secs[0]; NSEC];
    s.copy_from_slice(&secs[..NSEC]);
    if backward {
        for i in (range.0..range.1).rev() {
            cascade(p.add(2 * i), &mut s);
        }
    } else {
        for i in range.0..range.1 {
            cascade(p.add(2 * i), &mut s);
        }
    }
    secs[..NSEC].copy_from_slice(&s);
}

fn pass(buf: &mut [f32], from: usize, to: usize, backward: bool, secs: &mut [Section]) {
    debug_assert!(buf.len() >= 2 * to);
    let p = buf.as_mut_ptr();
    for part in secs.chunks_mut(2) {
        unsafe {
            if part.len() == 2 {
                run::<2>(p, (from, to), backward, part);
            } else {
                run::<1>(p, (from, to), backward, part);
            }
        }
    }
}

/// Ring down `BLOCK` samples (zero input) from `p`. Returns true if the first
/// section came near the quiet threshold, i.e. the block needs the careful loop.
unsafe fn ring_block<const NSEC: usize>(p: *mut f32, secs: &mut [Section]) -> bool {
    let mut s = [secs[0]; NSEC];
    s.copy_from_slice(&secs[..NSEC]);
    let mut near = f64x2_splat(0.0);
    for i in 0..BLOCK {
        let y = s[0].step(f64x2_splat(0.0));
        let mag = f64x2_add(f64x2_add(f64x2_abs(y), f64x2_abs(s[0].z1)), f64x2_abs(s[0].z2));
        near = v128_or(near, f64x2_lt(mag, f64x2_splat(1e-13)));
        let mut v = f32x4_demote_f64x2_zero(y);
        for sec in s[1..].iter_mut() {
            v = f32x4_demote_f64x2_zero(sec.step(f64x2_promote_low_f32x4(v)));
        }
        v128_store64_lane::<0>(v, p.add(2 * i) as *mut u64);
    }
    secs[..NSEC].copy_from_slice(&s);
    v128_any_true(near)
}

/// Pair version of `sos_filtfilt_inplace` (`fb`) / `sos_filter_inplace`.
pub fn filter_pair_inplace(l: &mut [f32], r: &mut [f32], sos: &[f64], fb: bool, scratch: &mut Vec<f32>) {
    let n = l.len().min(r.len());
    if sos.is_empty() || n == 0 || (fb && n == 1) {
        return;
    }
    let pad = if fb { (n - 1).min(20000) } else { 0 };
    let total = n + 2 * pad;
    scratch.resize(2 * total, 0.0);
    // Even reflection (padtype 'even') around both ends.
    let (left, rest) = scratch.split_at_mut(2 * pad);
    let (mid, right) = rest.split_at_mut(2 * n);
    for (s, i) in left.chunks_exact_mut(2).zip((1..=pad).rev()) {
        s.copy_from_slice(&[l[i], r[i]]);
    }
    for ((s, &a), &b) in mid.chunks_exact_mut(2).zip(&l[..n]).zip(&r[..n]) {
        s.copy_from_slice(&[a, b]);
    }
    for (j, s) in right.chunks_exact_mut(2).enumerate() {
        s.copy_from_slice(&[l[n - 2 - j], r[n - 2 - j]]);
    }
    let x0 = if fb { [scratch[0], scratch[1]] } else { [0.0; 2] };
    pass(scratch, 0, total, false, &mut sections(sos, x0));
    if fb {
        let x1 = [scratch[2 * total - 2], scratch[2 * total - 1]];
        pass(scratch, pad, total, true, &mut sections(sos, x1));
    }
    for (i, s) in scratch[2 * pad..2 * (pad + n)].chunks_exact(2).enumerate() {
        l[i] = s[0];
        r[i] = s[1];
    }
}

/// Pair version of `sos_filter_sparse_cell` for equal-length cells. Returns the
/// active length per channel, or `None` when the ring-down does not finish
/// within the scratch cap (caller falls back to the scalar kernel).
#[allow(clippy::too_many_arguments)]
pub fn filter_sparse_pair(
    cells: [&[f32]; 2],
    scale: f32,
    logical_len: usize,
    sos: &[f64],
    fb: bool,
    scratch: &mut Vec<f32>,
    out: &mut [Vec<f32>; 2],
) -> Option<[usize; 2]> {
    let nsec = sos.len() / 5;
    let clen = cells[0].len();
    if nsec == 0 || nsec > MAX_SECTIONS || cells[1].len() != clen || clen == 0 || clen > logical_len {
        return None;
    }
    let mut pad = 0;
    let mut max = logical_len;
    if fb {
        let padlen = (logical_len - 1).min(20000);
        if logical_len <= padlen + clen || clen > padlen {
            return None;
        }
        pad = clen - 1;
        max = pad + logical_len + padlen;
    }
    let cap = max.min(SPARSE_CAP);
    let n_in = pad + clen;
    if n_in >= cap {
        return None;
    }
    if scratch.len() < 2 * cap {
        scratch.resize(2 * cap, 0.0);
    }
    for (c, cell) in cells.iter().enumerate() {
        for j in 0..pad {
            scratch[2 * j + c] = cell[pad - j] * scale;
        }
        for j in 0..clen {
            scratch[2 * (pad + j) + c] = cell[j] * scale;
        }
    }
    let mut secs = sections(sos, [0.0; 2]);
    pass(scratch, 0, n_in, false, &mut secs);

    // Ring-down: a section is watched per lane once its input has ended, and
    // is retired (state zeroed) after 16 consecutive quiet samples.
    let mut active = [0usize; 2];
    unsafe {
        let zero = f64x2_splat(0.0);
        let one = i64x2_splat(1);
        let lim = i64x2_splat(16);
        let tiny = f64x2_splat(1e-13);
        let mut ended = [zero; MAX_SECTIONS + 1];
        ended[0] = i64x2_splat(-1);
        let mut quiet = [zero; MAX_SECTIONS];
        let p = scratch.as_mut_ptr();
        let mut first = 0; // sections before this are retired in both lanes
        let mut i = n_in;
        let mut blocks = true;
        while first < nsec {
            // Fast path: both lanes watch only section `first`, far from quiet.
            while blocks && i + BLOCK <= cap {
                let saved = secs.clone();
                let (q, rest) = (p.add(2 * i), &mut secs[first..]);
                let near = match nsec - first {
                    1 => ring_block::<1>(q, rest),
                    2 => ring_block::<2>(q, rest),
                    3 => ring_block::<3>(q, rest),
                    4 => ring_block::<4>(q, rest),
                    5 => ring_block::<5>(q, rest),
                    _ => true,
                };
                if near {
                    secs = saved;
                    blocks = false;
                } else {
                    i += BLOCK;
                }
            }
            if i >= cap {
                return None;
            }
            let mut v = zero;
            // Whether this section's input ended before the current sample.
            let mut input_ended = ended[first];
            for s in first..nsec {
                let sec = &mut secs[s];
                let y = sec.step(f64x2_promote_low_f32x4(v));
                v = f32x4_demote_f64x2_zero(y);
                let watch = v128_andnot(input_ended, ended[s + 1]);
                input_ended = ended[s + 1];
                if !v128_any_true(watch) {
                    continue;
                }
                let mag = f64x2_add(f64x2_add(f64x2_abs(y), f64x2_abs(sec.z1)), f64x2_abs(sec.z2));
                let q = v128_and(f64x2_lt(mag, tiny), watch);
                quiet[s] = v128_and(i64x2_add(quiet[s], one), q);
                let done = i64x2_eq(quiet[s], lim);
                if v128_any_true(done) {
                    sec.z1 = v128_andnot(sec.z1, done);
                    sec.z2 = v128_andnot(sec.z2, done);
                    ended[s + 1] = v128_or(ended[s + 1], done);
                    if s + 1 == nsec {
                        let m = i64x2_bitmask(done);
                        for (c, a) in active.iter_mut().enumerate() {
                            if m >> c & 1 == 1 {
                                *a = i + 1;
                            }
                        }
                    }
                }
            }
            v128_store64_lane::<0>(v, p.add(2 * i) as *mut u64);
            while first < nsec && i64x2_all_true(ended[first + 1]) {
                first += 1;
                blocks = first < nsec && !v128_any_true(v128_or(ended[first + 1], quiet[first]));
            }
            i += 1;
        }
    }
    if fb {
        // `active == max` would need steady-state seeding; let the scalar path do it.
        if active[0].max(active[1]) >= max {
            return None;
        }
        pass(scratch, pad, active[0].max(active[1]), true, &mut sections(sos, [0.0; 2]));
    }
    Some([0, 1].map(|c| {
        let len = (active[c] - pad).min(logical_len);
        out[c].clear();
        out[c].extend(scratch[2 * pad..2 * (pad + len)].chunks_exact(2).map(|s| s[c]));
        len
    }))
}
