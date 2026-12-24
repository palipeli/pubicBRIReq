//! Diffuse-field accumulation kernel for WASM SIMD128: dB power of many short
//! signals (<= 512 samples, zero-padded to 65536) plus a room spectrum.
//!
//! Bins k = 256 q + r are computed as 256-point FFTs over q for each r in
//! 0..=128 (conjugate symmetry covers the rest). Four r are processed per
//! vector in split re/im form, and all signals are run through one group of
//! four r before moving on, so everything a group touches stays in L1/L2.

use core::arch::wasm32::*;

use crate::dsp::fast_pow_to_db_v128;
use crate::fft::Complex;

const N: usize = 65536;
const HALF: usize = N / 2 + 1;
/// Groups of four consecutive r (the last one only contributes r = 128).
pub const GROUPS: usize = 33;
/// q slots at each end of the transposed layout that map to bins < 4096.
const LF_Q: usize = 16;

/// Split-complex spectrum in `[group][q]` order, 4 r per vector.
pub type Spec = Vec<[v128; 2]>;

pub struct DfSoa {
    /// `W_65536^(n r)`, `[group][n]`.
    tw: Vec<[v128; 2]>,
    /// `W_256^r` per group (samples 256..512 fold onto 0..256).
    fold: Vec<[v128; 2]>,
    /// Splatted inner twiddles `W_256^k`.
    w256: Vec<[v128; 2]>,
}

/// One input signal: body samples, room spectrum and remainder coefficients.
pub struct Item<'a> {
    pub x: &'a [f32],
    pub room: Option<&'a [[v128; 2]]>,
    pub coef: &'a [f32],
}

fn cis(k: usize, n: usize) -> (f32, f32) {
    let a = -2.0 * std::f64::consts::PI * (k % n) as f64 / n as f64;
    (a.cos() as f32, a.sin() as f32)
}

fn lanes(f: impl Fn(usize) -> (f32, f32)) -> [v128; 2] {
    let v = [f(0), f(1), f(2), f(3)];
    [
        f32x4(v[0].0, v[1].0, v[2].0, v[3].0),
        f32x4(v[0].1, v[1].1, v[2].1, v[3].1),
    ]
}

#[inline(always)]
fn mul(a: [v128; 2], b: [v128; 2]) -> [v128; 2] {
    [
        f32x4_sub(f32x4_mul(a[0], b[0]), f32x4_mul(a[1], b[1])),
        f32x4_add(f32x4_mul(a[0], b[1]), f32x4_mul(a[1], b[0])),
    ]
}
#[inline(always)]
fn add(a: [v128; 2], b: [v128; 2]) -> [v128; 2] {
    [f32x4_add(a[0], b[0]), f32x4_add(a[1], b[1])]
}
#[inline(always)]
fn sub(a: [v128; 2], b: [v128; 2]) -> [v128; 2] {
    [f32x4_sub(a[0], b[0]), f32x4_sub(a[1], b[1])]
}
/// Radix-4 butterfly (forward).
#[inline(always)]
fn bf4(v: [[v128; 2]; 4]) -> [[v128; 2]; 4] {
    let (a, b) = (add(v[0], v[2]), sub(v[0], v[2]));
    let (c, d) = (add(v[1], v[3]), sub(v[1], v[3]));
    // b -/+ i d
    let (bm, bp) = (
        [f32x4_add(b[0], d[1]), f32x4_sub(b[1], d[0])],
        [f32x4_sub(b[0], d[1]), f32x4_add(b[1], d[0])],
    );
    [add(a, c), bm, sub(a, c), bp]
}

impl DfSoa {
    pub fn new() -> DfSoa {
        let mut tw = Vec::with_capacity(GROUPS * 256);
        let mut fold = Vec::with_capacity(GROUPS);
        for g in 0..GROUPS {
            fold.push(lanes(|l| cis(4 * g + l, 256)));
            for n in 0..256 {
                tw.push(lanes(|l| cis(n * (4 * g + l), N)));
            }
        }
        let w256 = (0..256)
            .map(|k| {
                let c = cis(k, 256);
                [f32x4_splat(c.0), f32x4_splat(c.1)]
            })
            .collect();
        DfSoa { tw, fold, w256 }
    }

    /// Stockham stage: `src` sub-transforms of length `ns` -> `4 ns`.
    #[inline(always)]
    fn stage(&self, src: &[[v128; 2]; 256], dst: &mut [[v128; 2]; 256], ns: usize) {
        let step = 64 / ns;
        for m in 0..ns {
            let (w1, w2, w3) = (self.w256[m * step], self.w256[2 * m * step], self.w256[3 * m * step]);
            for b in 0..step {
                let j = b * ns + m;
                let o = b * 4 * ns + m;
                // SAFETY: j < 64 and o + 3 ns < 256 for ns in {4, 16, 64}.
                unsafe {
                    let s = |i: usize| *src.get_unchecked(i);
                    let v = bf4([s(j), mul(s(j + 64), w1), mul(s(j + 128), w2), mul(s(j + 192), w3)]);
                    for (i, v) in v.into_iter().enumerate() {
                        *dst.get_unchecked_mut(o + i * ns) = v;
                    }
                }
            }
        }
    }

    /// Bins `256 q + r` for the four r of `group`, q = 0..256, into `out`.
    #[inline(always)]
    fn transform(&self, x: &[f32], group: usize, tmp: &mut [[v128; 2]; 256], out: &mut [[v128; 2]; 256]) {
        let tw = &self.tw[group * 256..][..256];
        let fold = self.fold[group];
        let (x0, x1) = x.split_at(256);
        let input = |n: usize| -> [v128; 2] {
            let a = f32x4_splat(x0[n]);
            if x1.is_empty() {
                return [f32x4_mul(a, tw[n][0]), f32x4_mul(a, tw[n][1])];
            }
            let b = f32x4_splat(x1[n]);
            mul([f32x4_add(a, f32x4_mul(b, fold[0])), f32x4_mul(b, fold[1])], tw[n])
        };
        for j in 0..64 {
            let v = bf4([input(j), input(j + 64), input(j + 128), input(j + 192)]);
            tmp[4 * j..4 * j + 4].copy_from_slice(&v);
        }
        self.stage(tmp, out, 4);
        self.stage(out, tmp, 16);
        self.stage(tmp, out, 64);
    }

    /// Sum over `items` of `10 log10 max(|X + room|^2, 1e-24)`, per bin, into
    /// `out[0..=32768]`. `lf`: remainder spectra from `lf_basis` (`[group]`).
    pub fn accumulate(&self, items: &[Item], lf: &[Vec<[v128; 2]>], out: &mut [f32]) {
        let zero = f32x4_splat(0.0);
        let mut tmp = [[zero; 2]; 256];
        let mut spec = [[zero; 2]; 256];
        for g in 0..GROUPS {
            // Sum of logs = log of the product: multiply mantissas, add
            // exponents, and take one logarithm per bin at the end.
            let mut mant = [f32x4_splat(1.0); 256];
            let mut expo = [zero; 256];
            for (n, it) in items.iter().enumerate() {
                self.transform(it.x, g, &mut tmp, &mut spec);
                for (b, &c) in it.coef.iter().enumerate() {
                    let c = f32x4_splat(c);
                    let basis = &lf[b][g * 2 * LF_Q..][..2 * LF_Q];
                    for (i, v) in basis.iter().enumerate() {
                        let q = if i < LF_Q { i } else { 256 - 2 * LF_Q + i };
                        spec[q] = [
                            f32x4_add(spec[q][0], f32x4_mul(c, v[0])),
                            f32x4_add(spec[q][1], f32x4_mul(c, v[1])),
                        ];
                    }
                }
                let room = it.room.map(|r| &r[g * 256..][..256]);
                if let Some(room) = room {
                    for (v, r) in spec.iter_mut().zip(room) {
                        *v = add(*v, *r);
                    }
                }
                for ((v, m), e) in spec.iter().zip(&mut mant).zip(&mut expo) {
                    let p = f32x4_add(f32x4_mul(v[0], v[0]), f32x4_mul(v[1], v[1]));
                    let p = f32x4_pmax(p, f32x4_splat(1e-24));
                    *e = i32x4_add(*e, u32x4_shr(p, 23));
                    *m = f32x4_mul(*m, v128_or(v128_and(p, i32x4_splat(0x007f_ffff)), f32x4_splat(1.0)));
                }
                if n % 64 == 63 {
                    // Keep the mantissa product in range.
                    for (m, e) in mant.iter_mut().zip(&mut expo) {
                        *e = i32x4_add(*e, i32x4_sub(u32x4_shr(*m, 23), i32x4_splat(127)));
                        *m = v128_or(v128_and(*m, i32x4_splat(0x007f_ffff)), f32x4_splat(1.0));
                    }
                }
            }
            let bias = i32x4_splat(127 * items.len() as i32);
            for (q, (m, e)) in mant.iter().zip(&expo).enumerate() {
                let e = f32x4_convert_i32x4(i32x4_sub(*e, bias));
                let a = f32x4_add(f32x4_mul(e, f32x4_splat(3.010_3)), unsafe { fast_pow_to_db_v128(*m) });
                let mut l = [0.0f32; 4];
                unsafe { v128_store(l.as_mut_ptr() as *mut v128, a) };
                for (i, v) in l.into_iter().enumerate() {
                    let r = 4 * g + i;
                    let k = 256 * q + r;
                    if r < 128 || (r == 128 && k < HALF) {
                        out[if k < HALF { k } else { N - k }] = v;
                    }
                }
            }
        }
    }

    fn pick(spec: &[Complex<f32>], k: usize) -> (f32, f32) {
        let k = k % N;
        let (c, s) = if k < HALF { (k, 1.0) } else { (N - k, -1.0) };
        spec.get(c).map_or((0.0, 0.0), |v| (v.re, s * v.im))
    }

    /// Half spectrum -> `[group][q]` layout.
    pub fn transpose(spec: &[Complex<f32>]) -> Spec {
        (0..GROUPS * 256)
            .map(|i| lanes(|l| Self::pick(spec, 256 * (i % 256) + 4 * (i / 256) + l)))
            .collect()
    }

    /// Low bins of a remainder spectrum -> `[group][2 * LF_Q]`: slots that map
    /// to bins below 4096 at either end of the q range.
    pub fn lf_basis(spec: &[Complex<f32>]) -> Vec<[v128; 2]> {
        (0..GROUPS * 2 * LF_Q)
            .map(|i| {
                let (g, s) = (i / (2 * LF_Q), i % (2 * LF_Q));
                let q = if s < LF_Q { s } else { 256 - 2 * LF_Q + s };
                lanes(|l| Self::pick(spec, 256 * q + 4 * g + l))
            })
            .collect()
    }
}
