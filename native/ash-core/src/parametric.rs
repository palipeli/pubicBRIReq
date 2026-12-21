//! Parametric EQ fit ported from js/16 `buildParametricEqAsh`: 50 peaking
//! SOS sections fitted to the inverse-DF target with bound-projected
//! Levenberg–Marquardt and an analytic Jacobian.
//!
//! Optimized layout:
//! - Column-major padded Jacobian `jac[col * stride + i]` so `eval_resp`
//!   writes sequentially and `J^T J` runs as a 4x4 register-tiled SIMD128
//!   dot-product microkernel (zero read-modify-write traffic on `jtj`).
//! - Algebraic peaking-biquad simplification eliminates `hr`, `hi`, `hypot`,
//!   `sqrt`, and collapses 50 per-filter `log10` calls into 1 per frequency.
//! - Preallocated Cholesky scratch (zero per-attempt allocations).

use crate::dsp::sos_filter_f64_inplace;
use std::collections::BTreeSet;

const FS: f64 = 44100.0;
const NF: usize = 8192;
const HALF_P: usize = NF / 2 + 1;
const NUM_F: usize = 50;
const N_PAR: usize = NUM_F * 3;
const C20: f64 = 20.0 / std::f64::consts::LN_10;
const LN10_DIV_40: f64 = std::f64::consts::LN_10 / 40.0;

#[inline(always)]
fn dot_f64(a: &[f64], b: &[f64]) -> f64 {
    let n = a.len();
    let mut i = 0usize;
    #[allow(unused_assignments)]
    let mut sum = 0.0f64;
    #[cfg(all(target_arch = "wasm32", target_feature = "simd128"))]
    unsafe {
        use core::arch::wasm32::*;
        let ap = a.as_ptr();
        let bp = b.as_ptr();
        let mut s0 = f64x2_splat(0.0);
        let mut s1 = f64x2_splat(0.0);
        while i + 4 <= n {
            s0 = f64x2_add(
                s0,
                f64x2_mul(
                    v128_load(ap.add(i) as *const v128),
                    v128_load(bp.add(i) as *const v128),
                ),
            );
            s1 = f64x2_add(
                s1,
                f64x2_mul(
                    v128_load(ap.add(i + 2) as *const v128),
                    v128_load(bp.add(i + 2) as *const v128),
                ),
            );
            i += 4;
        }
        let s = f64x2_add(s0, s1);
        sum = f64x2_extract_lane::<0>(s) + f64x2_extract_lane::<1>(s);
    }
    while i < n {
        sum += a[i] * b[i];
        i += 1;
    }
    sum
}

/// 4x2 register-tiled SIMD128 dot-product block for `J^T J` (accumulates 8
/// dot products simultaneously in registers from 6 vector loads per step).
#[inline]
fn compute_jtj_jtr(
    jac: &[f64],
    r: &[f64],
    n_fit: usize,
    stride: usize,
    jtj: &mut [f64],
    jtr: &mut [f64],
) {
    for a in 0..N_PAR {
        let col_a = &jac[a * stride..a * stride + n_fit];
        jtr[a] = dot_f64(col_a, &r[..n_fit]);
    }
    // Compute upper triangle of J^T J with 4-row blocking on `a`
    let mut a = 0usize;
    while a + 4 <= N_PAR {
        let a0 = &jac[a * stride..a * stride + stride];
        let a1 = &jac[(a + 1) * stride..(a + 1) * stride + stride];
        let a2 = &jac[(a + 2) * stride..(a + 2) * stride + stride];
        let a3 = &jac[(a + 3) * stride..(a + 3) * stride + stride];
        // Diagonal 4x4 triangle
        for da in 0..4 {
            let ca = &jac[(a + da) * stride..(a + da) * stride + stride];
            for db in da..4 {
                let cb = &jac[(a + db) * stride..(a + db) * stride + stride];
                let v = dot_f64(ca, cb);
                jtj[(a + da) * N_PAR + (a + db)] = v;
                jtj[(a + db) * N_PAR + (a + da)] = v;
            }
        }
        // Off-diagonal columns b = a+4..N_PAR, 2 columns at a time
        let mut b = a + 4;
        while b + 2 <= N_PAR {
            let b0 = &jac[b * stride..b * stride + stride];
            let b1 = &jac[(b + 1) * stride..(b + 1) * stride + stride];
            #[allow(unused_assignments)]
            let (mut s00, mut s01, mut s10, mut s11, mut s20, mut s21, mut s30, mut s31) =
                (0.0f64, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0);
            #[cfg(all(target_arch = "wasm32", target_feature = "simd128"))]
            unsafe {
                use core::arch::wasm32::*;
                let mut v00 = f64x2_splat(0.0);
                let mut v01 = f64x2_splat(0.0);
                let mut v10 = f64x2_splat(0.0);
                let mut v11 = f64x2_splat(0.0);
                let mut v20 = f64x2_splat(0.0);
                let mut v21 = f64x2_splat(0.0);
                let mut v30 = f64x2_splat(0.0);
                let mut v31 = f64x2_splat(0.0);
                let (p_a0, p_a1, p_a2, p_a3) = (a0.as_ptr(), a1.as_ptr(), a2.as_ptr(), a3.as_ptr());
                let (p_b0, p_b1) = (b0.as_ptr(), b1.as_ptr());
                let mut i = 0usize;
                while i < stride {
                    let vb0 = v128_load(p_b0.add(i) as *const v128);
                    let vb1 = v128_load(p_b1.add(i) as *const v128);
                    let va0 = v128_load(p_a0.add(i) as *const v128);
                    v00 = f64x2_add(v00, f64x2_mul(va0, vb0));
                    v01 = f64x2_add(v01, f64x2_mul(va0, vb1));
                    let va1 = v128_load(p_a1.add(i) as *const v128);
                    v10 = f64x2_add(v10, f64x2_mul(va1, vb0));
                    v11 = f64x2_add(v11, f64x2_mul(va1, vb1));
                    let va2 = v128_load(p_a2.add(i) as *const v128);
                    v20 = f64x2_add(v20, f64x2_mul(va2, vb0));
                    v21 = f64x2_add(v21, f64x2_mul(va2, vb1));
                    let va3 = v128_load(p_a3.add(i) as *const v128);
                    v30 = f64x2_add(v30, f64x2_mul(va3, vb0));
                    v31 = f64x2_add(v31, f64x2_mul(va3, vb1));
                    i += 2;
                }
                s00 = f64x2_extract_lane::<0>(v00) + f64x2_extract_lane::<1>(v00);
                s01 = f64x2_extract_lane::<0>(v01) + f64x2_extract_lane::<1>(v01);
                s10 = f64x2_extract_lane::<0>(v10) + f64x2_extract_lane::<1>(v10);
                s11 = f64x2_extract_lane::<0>(v11) + f64x2_extract_lane::<1>(v11);
                s20 = f64x2_extract_lane::<0>(v20) + f64x2_extract_lane::<1>(v20);
                s21 = f64x2_extract_lane::<0>(v21) + f64x2_extract_lane::<1>(v21);
                s30 = f64x2_extract_lane::<0>(v30) + f64x2_extract_lane::<1>(v30);
                s31 = f64x2_extract_lane::<0>(v31) + f64x2_extract_lane::<1>(v31);
            }
            #[cfg(not(all(target_arch = "wasm32", target_feature = "simd128")))]
            for i in 0..stride {
                let (xb0, xb1) = (b0[i], b1[i]);
                let (xa0, xa1, xa2, xa3) = (a0[i], a1[i], a2[i], a3[i]);
                s00 += xa0 * xb0;
                s01 += xa0 * xb1;
                s10 += xa1 * xb0;
                s11 += xa1 * xb1;
                s20 += xa2 * xb0;
                s21 += xa2 * xb1;
                s30 += xa3 * xb0;
                s31 += xa3 * xb1;
            }
            let vals = [[s00, s01], [s10, s11], [s20, s21], [s30, s31]];
            for da in 0..4 {
                jtj[(a + da) * N_PAR + b] = vals[da][0];
                jtj[b * N_PAR + (a + da)] = vals[da][0];
                jtj[(a + da) * N_PAR + (b + 1)] = vals[da][1];
                jtj[(b + 1) * N_PAR + (a + da)] = vals[da][1];
            }
            b += 2;
        }
        while b < N_PAR {
            let cb = &jac[b * stride..b * stride + stride];
            for da in 0..4 {
                let ca = &jac[(a + da) * stride..(a + da) * stride + stride];
                let v = dot_f64(ca, cb);
                jtj[(a + da) * N_PAR + b] = v;
                jtj[b * N_PAR + (a + da)] = v;
            }
            b += 1;
        }
        a += 4;
    }
    while a < N_PAR {
        let ca = &jac[a * stride..a * stride + stride];
        for b in a..N_PAR {
            let cb = &jac[b * stride..b * stride + stride];
            let v = dot_f64(ca, cb);
            jtj[a * N_PAR + b] = v;
            jtj[b * N_PAR + a] = v;
        }
        a += 1;
    }
}

fn solve_cholesky_scratch(
    amat: &[f64],
    bvec: &[f64],
    l: &mut [f64],
    y: &mut [f64],
    x: &mut [f64],
) -> bool {
    let n = bvec.len();
    l.copy_from_slice(amat);
    for i in 0..n {
        let i_row = i * n;
        for j in 0..i {
            let j_row = j * n;
            let s = l[i_row + j] - dot_f64(&l[i_row..i_row + j], &l[j_row..j_row + j]);
            l[i_row + j] = s / l[j_row + j];
        }
        let diag = l[i_row + i] - dot_f64(&l[i_row..i_row + i], &l[i_row..i_row + i]);
        if diag <= 0.0 || !diag.is_finite() {
            return false;
        }
        l[i_row + i] = diag.sqrt();
    }
    for i in 0..n {
        let i_row = i * n;
        let s = bvec[i] - dot_f64(&l[i_row..i_row + i], &y[..i]);
        y[i] = s / l[i_row + i];
    }
    x.copy_from_slice(y);
    for i in (0..n).rev() {
        let i_row = i * n;
        let xi = x[i] / l[i_row + i];
        x[i] = xi;
        let mut k = 0usize;
        #[cfg(all(target_arch = "wasm32", target_feature = "simd128"))]
        unsafe {
            use core::arch::wasm32::*;
            let vxi = f64x2_splat(xi);
            let lp = l.as_ptr().add(i_row);
            let xp = x.as_mut_ptr();
            while k + 2 <= i {
                let vx = v128_load(xp.add(k) as *const v128);
                let vl = v128_load(lp.add(k) as *const v128);
                v128_store(xp.add(k) as *mut v128, f64x2_sub(vx, f64x2_mul(vl, vxi)));
                k += 2;
            }
        }
        while k < i {
            x[k] -= l[i_row + k] * xi;
            k += 1;
        }
    }
    true
}

struct Fit {
    n_fit: usize,
    stride: usize,
    target: Vec<f64>,
    z1r: Vec<f64>,
    z1i: Vec<f64>,
    opz2r: Vec<f64>, // 1 + z2r
    omz2r: Vec<f64>, // 1 - z2r
    z2i: Vec<f64>,
}

impl Fit {
    fn eval_resp(
        &self,
        pp: &[f64],
        want_jac: bool,
        resp: &mut [f64],
        prod: &mut [f64],
        jac: &mut [f64],
    ) {
        let n_fit = self.n_fit;
        let stride = self.stride;
        prod[..n_fit].fill(1.0);
        let dw = 2.0 * std::f64::consts::PI / FS;
        for k in 0..NUM_F {
            let f0 = pp[k * 3].exp();
            let gain = pp[k * 3 + 1];
            let q = pp[k * 3 + 2].exp();
            let a_gain = (gain * LN10_DIV_40).exp();
            let inv_a = 1.0 / a_gain;
            let w0 = dw * f0;
            let (sin_w0, cos_w0) = w0.sin_cos();
            let alpha = sin_w0 / (2.0 * q);
            let b1 = -2.0 * cos_w0;
            let p_num = alpha * a_gain;
            let p_den = alpha * inv_a;

            if !want_jac {
                let mut i = 0usize;
                #[cfg(all(target_arch = "wasm32", target_feature = "simd128"))]
                unsafe {
                    use core::arch::wasm32::*;
                    let vb1 = f64x2_splat(b1);
                    let vpn = f64x2_splat(p_num);
                    let vpd = f64x2_splat(p_den);
                    let (pz1r, pz1i) = (self.z1r.as_ptr(), self.z1i.as_ptr());
                    let (pop, pom, pz2i) = (self.opz2r.as_ptr(), self.omz2r.as_ptr(), self.z2i.as_ptr());
                    let pp = prod.as_mut_ptr();
                    while i + 2 <= n_fit {
                        let z1r = v128_load(pz1r.add(i) as *const v128);
                        let z1i = v128_load(pz1i.add(i) as *const v128);
                        let z2i = v128_load(pz2i.add(i) as *const v128);
                        let s_re = v128_load(pom.add(i) as *const v128);
                        let s_im = f64x2_neg(z2i);
                        let c_re = f64x2_add(v128_load(pop.add(i) as *const v128), f64x2_mul(vb1, z1r));
                        let c_im = f64x2_add(z2i, f64x2_mul(vb1, z1i));
                        let nr = f64x2_add(c_re, f64x2_mul(vpn, s_re));
                        let ni = f64x2_add(c_im, f64x2_mul(vpn, s_im));
                        let dr = f64x2_add(c_re, f64x2_mul(vpd, s_re));
                        let di = f64x2_add(c_im, f64x2_mul(vpd, s_im));
                        let nn = f64x2_add(f64x2_mul(nr, nr), f64x2_mul(ni, ni));
                        let dd = f64x2_add(f64x2_mul(dr, dr), f64x2_mul(di, di));
                        let pr = v128_load(pp.add(i) as *const v128);
                        v128_store(pp.add(i) as *mut v128, f64x2_mul(pr, f64x2_div(nn, dd)));
                        i += 2;
                    }
                }
                while i < n_fit {
                    let c_re = self.opz2r[i] + b1 * self.z1r[i];
                    let c_im = self.z2i[i] + b1 * self.z1i[i];
                    let s_re = self.omz2r[i];
                    let s_im = -self.z2i[i];
                    let nr = c_re + p_num * s_re;
                    let ni = c_im + p_num * s_im;
                    let dr = c_re + p_den * s_re;
                    let di = c_im + p_den * s_im;
                    prod[i] *= (nr * nr + ni * ni) / (dr * dr + di * di);
                    i += 1;
                }
            } else {
                // Chain rule folded directly into d(params)/d(ln f0, gain, ln q):
                let db1_dlnf = 2.0 * sin_w0 * w0;
                let da_dlnf = (cos_w0 / (2.0 * q)) * w0;
                let dp_num_dlnf = da_dlnf * a_gain;
                let dp_den_dlnf = da_dlnf * inv_a;
                let dp_num_dg = p_num * LN10_DIV_40;
                let dp_den_dg = -p_den * LN10_DIV_40;
                let dp_num_dlnq = -p_num;
                let dp_den_dlnq = -p_den;

                let col0 = (k * 3) * stride;
                let col1 = (k * 3 + 1) * stride;
                let col2 = (k * 3 + 2) * stride;
                let mut i = 0usize;
                #[cfg(all(target_arch = "wasm32", target_feature = "simd128"))]
                unsafe {
                    use core::arch::wasm32::*;
                    let vb1 = f64x2_splat(b1);
                    let vpn = f64x2_splat(p_num);
                    let vpd = f64x2_splat(p_den);
                    let vc20 = f64x2_splat(C20);
                    let v_db1 = f64x2_splat(db1_dlnf);
                    let v_pnf = f64x2_splat(dp_num_dlnf);
                    let v_pdf = f64x2_splat(dp_den_dlnf);
                    let v_png = f64x2_splat(dp_num_dg);
                    let v_pdg = f64x2_splat(dp_den_dg);
                    let v_pnq = f64x2_splat(dp_num_dlnq);
                    let v_pdq = f64x2_splat(dp_den_dlnq);
                    let one = f64x2_splat(1.0);
                    let (pz1r, pz1i) = (self.z1r.as_ptr(), self.z1i.as_ptr());
                    let (pop, pom, pz2i) = (self.opz2r.as_ptr(), self.omz2r.as_ptr(), self.z2i.as_ptr());
                    let pp = prod.as_mut_ptr();
                    let pj0 = jac.as_mut_ptr().add(col0);
                    let pj1 = jac.as_mut_ptr().add(col1);
                    let pj2 = jac.as_mut_ptr().add(col2);
                    while i + 2 <= n_fit {
                        let z1r = v128_load(pz1r.add(i) as *const v128);
                        let z1i = v128_load(pz1i.add(i) as *const v128);
                        let z2i = v128_load(pz2i.add(i) as *const v128);
                        let s_re = v128_load(pom.add(i) as *const v128);
                        let s_im = f64x2_neg(z2i);
                        let c_re = f64x2_add(v128_load(pop.add(i) as *const v128), f64x2_mul(vb1, z1r));
                        let c_im = f64x2_add(z2i, f64x2_mul(vb1, z1i));
                        let nr = f64x2_add(c_re, f64x2_mul(vpn, s_re));
                        let ni = f64x2_add(c_im, f64x2_mul(vpn, s_im));
                        let dr = f64x2_add(c_re, f64x2_mul(vpd, s_re));
                        let di = f64x2_add(c_im, f64x2_mul(vpd, s_im));
                        let nn = f64x2_add(f64x2_mul(nr, nr), f64x2_mul(ni, ni));
                        let dd = f64x2_add(f64x2_mul(dr, dr), f64x2_mul(di, di));
                        let inv_nn = f64x2_div(one, nn);
                        let inv_dd = f64x2_div(one, dd);
                        let pr = v128_load(pp.add(i) as *const v128);
                        v128_store(pp.add(i) as *mut v128, f64x2_mul(pr, f64x2_mul(nn, inv_dd)));

                        let dot_ns = f64x2_mul(f64x2_add(f64x2_mul(s_re, nr), f64x2_mul(s_im, ni)), inv_nn);
                        let dot_ds = f64x2_mul(f64x2_add(f64x2_mul(s_re, dr), f64x2_mul(s_im, di)), inv_dd);
                        let dot_nz1 = f64x2_mul(f64x2_add(f64x2_mul(z1r, nr), f64x2_mul(z1i, ni)), inv_nn);
                        let dot_dz1 = f64x2_mul(f64x2_add(f64x2_mul(z1r, dr), f64x2_mul(z1i, di)), inv_dd);

                        let j0 = f64x2_mul(
                            vc20,
                            f64x2_sub(
                                f64x2_add(f64x2_mul(v_db1, f64x2_sub(dot_nz1, dot_dz1)), f64x2_mul(v_pnf, dot_ns)),
                                f64x2_mul(v_pdf, dot_ds),
                            ),
                        );
                        let j1 = f64x2_mul(vc20, f64x2_sub(f64x2_mul(v_png, dot_ns), f64x2_mul(v_pdg, dot_ds)));
                        let j2 = f64x2_mul(vc20, f64x2_sub(f64x2_mul(v_pnq, dot_ns), f64x2_mul(v_pdq, dot_ds)));
                        v128_store(pj0.add(i) as *mut v128, j0);
                        v128_store(pj1.add(i) as *mut v128, j1);
                        v128_store(pj2.add(i) as *mut v128, j2);
                        i += 2;
                    }
                }
                while i < n_fit {
                    let z1r = self.z1r[i];
                    let z1i = self.z1i[i];
                    let s_re = self.omz2r[i];
                    let s_im = -self.z2i[i];
                    let c_re = self.opz2r[i] + b1 * z1r;
                    let c_im = self.z2i[i] + b1 * z1i;
                    let nr = c_re + p_num * s_re;
                    let ni = c_im + p_num * s_im;
                    let dr = c_re + p_den * s_re;
                    let di = c_im + p_den * s_im;
                    let nn = nr * nr + ni * ni;
                    let dd = dr * dr + di * di;
                    let inv_nn = 1.0 / nn;
                    let inv_dd = 1.0 / dd;
                    prod[i] *= nn * inv_dd;

                    let dot_ns = (s_re * nr + s_im * ni) * inv_nn;
                    let dot_ds = (s_re * dr + s_im * di) * inv_dd;
                    let dot_nz1 = (z1r * nr + z1i * ni) * inv_nn;
                    let dot_dz1 = (z1r * dr + z1i * di) * inv_dd;

                    jac[col0 + i] = C20
                        * (db1_dlnf * (dot_nz1 - dot_dz1) + dp_num_dlnf * dot_ns
                            - dp_den_dlnf * dot_ds);
                    jac[col1 + i] = C20 * (dp_num_dg * dot_ns - dp_den_dg * dot_ds);
                    jac[col2 + i] = C20 * (dp_num_dlnq * dot_ns - dp_den_dlnq * dot_ds);
                    i += 1;
                }
            }
        }
        for i in 0..n_fit {
            resp[i] = 10.0 * prod[i].max(1e-24).log10();
        }
    }
}

fn make_fit(half_mag_inv: &[f64], low_hz: f64, high_hz: f64) -> (Fit, Vec<f64>, Vec<f64>, Vec<f64>) {
    let inv_len = half_mag_inv.len().max(1);
    let mut diff_db = vec![0.0f64; HALF_P];
    for (i, slot) in diff_db.iter_mut().enumerate() {
        let pos = i as f64 * (inv_len - 1) as f64 / (HALF_P - 1) as f64;
        let lo = pos.floor().max(0.0) as usize;
        let hi = (lo + 1).min(inv_len - 1);
        let t = pos - lo as f64;
        let mag = (half_mag_inv[lo] * (1.0 - t) + half_mag_inv[hi] * t).max(1e-12);
        *slot = (20.0 * mag.log10()).clamp(-20.0, 20.0);
    }
    let mut fit_set = BTreeSet::new();
    let ln4096 = 4096.0f64.ln();
    for j in 0..512usize {
        let v = (ln4096 * j as f64 / 511.0).exp();
        fit_set.insert((v as usize).clamp(1, 4096));
    }
    let fit_idx: Vec<usize> = fit_set.into_iter().collect();
    let n_fit = fit_idx.len();
    let stride = (n_fit + 3) & !3;
    let mut target = vec![0.0f64; stride];
    let mut z1r = vec![0.0f64; stride];
    let mut z1i = vec![0.0f64; stride];
    let mut opz2r = vec![0.0f64; stride];
    let mut omz2r = vec![0.0f64; stride];
    let mut z2i = vec![0.0f64; stride];
    for (i, &idx) in fit_idx.iter().enumerate() {
        target[i] = diff_db[idx];
        let w = 2.0 * std::f64::consts::PI * idx as f64 / NF as f64;
        let (s1, c1) = w.sin_cos();
        let (s2, c2) = (2.0 * w).sin_cos();
        z1r[i] = c1;
        z1i[i] = -s1;
        opz2r[i] = 1.0 + c2;
        omz2r[i] = 1.0 - c2;
        z2i[i] = -s2;
    }
    let fit = Fit {
        n_fit,
        stride,
        target,
        z1r,
        z1i,
        opz2r,
        omz2r,
        z2i,
    };
    let mut p = vec![0.0f64; N_PAR];
    let mut lo_b = vec![0.0f64; N_PAR];
    let mut hi_b = vec![0.0f64; N_PAR];
    let (ln_lo, ln_hi) = (low_hz.ln(), high_hz.ln());
    for k in 0..NUM_F {
        let f0 = (ln_lo + ((ln_hi - ln_lo) * k as f64) / (NUM_F - 1) as f64).exp();
        let pos = ((f0 * NF as f64) / FS).min((HALF_P - 1) as f64 - 0.001);
        let lo = pos.floor().max(0.0) as usize;
        let g0 = diff_db[lo] + (diff_db[lo + 1] - diff_db[lo]) * (pos - lo as f64);
        p[k * 3] = f0.ln();
        p[k * 3 + 1] = g0;
        p[k * 3 + 2] = 0.0;
        lo_b[k * 3] = ln_lo;
        hi_b[k * 3] = ln_hi;
        lo_b[k * 3 + 1] = -15.0;
        hi_b[k * 3 + 1] = 15.0;
        lo_b[k * 3 + 2] = 0.5f64.ln();
        hi_b[k * 3 + 2] = 5.0f64.ln();
    }
    (fit, p, lo_b, hi_b)
}

pub fn build_parametric_eq(half_mag_inv: &[f64], low_hz: f64, high_hz: f64, out: &mut [f32]) -> f64 {
    if half_mag_inv.is_empty() || out.is_empty() {
        return f64::INFINITY;
    }
    let (fit, mut p, lo_b, hi_b) = make_fit(half_mag_inv, low_hz, high_hz);
    let n_fit = fit.n_fit;
    let stride = fit.stride;

    let mut resp = vec![0.0f64; stride];
    let mut prod = vec![1.0f64; stride];
    let mut jac = vec![0.0f64; N_PAR * stride];
    let mut trial_resp = vec![0.0f64; stride];
    let mut dummy_jac: Vec<f64> = Vec::new();
    let mut r = vec![0.0f64; stride];
    let mut jtj = vec![0.0f64; N_PAR * N_PAR];
    let mut jtr = vec![0.0f64; N_PAR];
    let mut amat = vec![0.0f64; N_PAR * N_PAR];
    let mut chol_l = vec![0.0f64; N_PAR * N_PAR];
    let mut chol_y = vec![0.0f64; N_PAR];
    let mut delta = vec![0.0f64; N_PAR];
    let mut neg = vec![0.0f64; N_PAR];
    let mut p_trial = vec![0.0f64; N_PAR];

    fit.eval_resp(&p, true, &mut resp, &mut prod, &mut jac);
    let mut cost = 0.0f64;
    for i in 0..n_fit {
        r[i] = resp[i] - fit.target[i];
        cost += r[i] * r[i];
    }
    let mut lambda = 1e-3f64;
    let mut stale = 0usize;
    for _iter in 0..250 {
        compute_jtj_jtr(&jac, &r, n_fit, stride, &mut jtj, &mut jtr);
        for d in 0..N_PAR {
            neg[d] = -jtr[d];
        }
        let mut accepted = false;
        for _attempt in 0..30 {
            amat.copy_from_slice(&jtj);
            for d in 0..N_PAR {
                amat[d * N_PAR + d] += lambda * jtj[d * N_PAR + d] + 1e-12;
            }
            if !solve_cholesky_scratch(&amat, &neg, &mut chol_l, &mut chol_y, &mut delta) {
                lambda *= 10.0;
                continue;
            }
            for d in 0..N_PAR {
                p_trial[d] = (p[d] + delta[d]).clamp(lo_b[d], hi_b[d]);
            }
            fit.eval_resp(&p_trial, false, &mut trial_resp, &mut prod, &mut dummy_jac);
            let mut tc = 0.0f64;
            for (&tr, &tg) in trial_resp.iter().zip(fit.target.iter()).take(n_fit) {
                let e = tr - tg;
                tc += e * e;
            }
            if tc < cost {
                let rel = (cost - tc) / cost.max(1e-30);
                p.copy_from_slice(&p_trial);
                cost = tc;
                lambda = (lambda / 3.0).max(1e-12);
                accepted = true;
                if rel < 1e-11 {
                    stale += 1;
                } else {
                    stale = 0;
                }
                break;
            }
            lambda *= 10.0;
            if lambda > 1e13 {
                break;
            }
        }
        if !accepted {
            break;
        }
        fit.eval_resp(&p, true, &mut resp, &mut prod, &mut jac);
        for i in 0..n_fit {
            r[i] = resp[i] - fit.target[i];
        }
        if stale >= 3 {
            break;
        }
    }

    let mut sections = vec![0.0f64; NUM_F * 5];
    for k in 0..NUM_F {
        let f0 = p[k * 3].exp();
        let gain = p[k * 3 + 1];
        let q = p[k * 3 + 2].exp();
        let a_gain = (gain * LN10_DIV_40).exp();
        let w0 = 2.0 * std::f64::consts::PI * f0 / FS;
        let (sin_w0, cos_w0) = w0.sin_cos();
        let alpha = sin_w0 / (2.0 * q);
        let b0 = 1.0 + alpha * a_gain;
        let b1 = -2.0 * cos_w0;
        let b2 = 1.0 - alpha * a_gain;
        let a0 = 1.0 + alpha / a_gain;
        let a1 = -2.0 * cos_w0;
        let a2 = 1.0 - alpha / a_gain;
        sections[k * 5] = b0 / a0;
        sections[k * 5 + 1] = b1 / a0;
        sections[k * 5 + 2] = b2 / a0;
        sections[k * 5 + 3] = a1 / a0;
        sections[k * 5 + 4] = a2 / a0;
    }
    let mut impulse = vec![0.0f64; NF];
    impulse[0] = 1.0;
    sos_filter_f64_inplace(&mut impulse, &sections);
    for i in 0..NF.min(out.len()) {
        out[i] = impulse[i] as f32;
    }
    cost
}
