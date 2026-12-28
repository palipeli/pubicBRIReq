//! The spectral multiply-add of the partitioned convolvers. Shared by `#[path]`:
//! briq, briq-surround and the spatial fold are separate binaries whose crates cannot
//! depend on each other without mixing their `extern "C"` exports.

use rustfft::num_complex::Complex;

/// `acc = sum of x * h` over all `terms` (offsets of their first bin in the
/// spectra `x` and `h`). The products of each bin are summed as they come,
/// [xr*hr, xi*hi] and [xr*hi, xi*hr], and combined into real and imaginary part
/// only once at the end, which halves the work of complex multiply-adds.
macro_rules! kernel {
    ($name:ident, $madd:ident $(, $feature:meta)?) => {
        #[cfg(all(target_arch = "wasm32", target_feature = "simd128"))]
        $(#[$feature])?
        fn $name(acc: &mut [Complex<f32>], x: &[Complex<f32>], h: &[Complex<f32>], terms: &[(usize, usize)]) {
            use core::arch::wasm32::*;
            /// Bins multiplied per pass: the sums of one pass stay in the L1 cache.
            const TILE: usize = 256;
            #[inline(always)]
            fn plain(a: v128, b: v128, c: v128) -> v128 {
                f32x4_add(f32x4_mul(a, b), c)
            }
            #[allow(unused_imports)]
            use f32x4_relaxed_madd as relaxed;
            let bins = acc.len();
            let even = bins & !1;
            for &(xo, ho) in terms {
                assert!(xo + bins <= x.len() && ho + bins <= h.len());
            }
            let mut start = 0;
            while start < even {
                let pairs = (even - start).min(TILE) / 2;
                let mut p = [f32x4_splat(0.0); TILE / 2];
                let mut q = [f32x4_splat(0.0); TILE / 2];
                let mut two = terms.chunks_exact(2);
                // SAFETY: `start + 2 * pairs <= bins`, and every term has `bins` bins.
                unsafe {
                    for t in &mut two {
                        let xa = x.as_ptr().add(t[0].0 + start) as *const v128;
                        let ha = h.as_ptr().add(t[0].1 + start) as *const v128;
                        let xb = x.as_ptr().add(t[1].0 + start) as *const v128;
                        let hb = h.as_ptr().add(t[1].1 + start) as *const v128;
                        for i in 0..pairs {
                            let (xv, hv) = (v128_load(xa.add(i)), v128_load(ha.add(i)));
                            let (yv, gv) = (v128_load(xb.add(i)), v128_load(hb.add(i)));
                            p[i] = $madd(yv, gv, $madd(xv, hv, p[i]));
                            let (hs, gs) = (i32x4_shuffle::<1, 0, 3, 2>(hv, hv), i32x4_shuffle::<1, 0, 3, 2>(gv, gv));
                            q[i] = $madd(yv, gs, $madd(xv, hs, q[i]));
                        }
                    }
                    for t in two.remainder() {
                        let xa = x.as_ptr().add(t.0 + start) as *const v128;
                        let ha = h.as_ptr().add(t.1 + start) as *const v128;
                        for i in 0..pairs {
                            let (xv, hv) = (v128_load(xa.add(i)), v128_load(ha.add(i)));
                            p[i] = $madd(xv, hv, p[i]);
                            q[i] = $madd(xv, i32x4_shuffle::<1, 0, 3, 2>(hv, hv), q[i]);
                        }
                    }
                    let out = acc.as_mut_ptr().add(start) as *mut v128;
                    for i in 0..pairs {
                        let re = f32x4_sub(i32x4_shuffle::<0, 2, 4, 6>(p[i], q[i]), i32x4_shuffle::<1, 3, 5, 7>(p[i], q[i]));
                        let im = f32x4_add(i32x4_shuffle::<0, 2, 4, 6>(p[i], q[i]), i32x4_shuffle::<1, 3, 5, 7>(p[i], q[i]));
                        // re[0..2] = real parts, im[2..4] = imaginary parts.
                        v128_store(out.add(i), i32x4_shuffle::<0, 6, 1, 7>(re, im));
                    }
                }
                start += 2 * pairs;
            }
            for i in even..bins {
                acc[i] = terms.iter().map(|&(xo, ho)| x[xo + i] * h[ho + i]).sum();
            }
        }
    };
}
kernel!(plain_sum, plain);

pub fn multiply_sum(acc: &mut [Complex<f32>], x: &[Complex<f32>], h: &[Complex<f32>], terms: &[(usize, usize)]) {
    #[cfg(all(target_arch = "wasm32", target_feature = "simd128"))]
    plain_sum(acc, x, h, terms);
    #[cfg(not(all(target_arch = "wasm32", target_feature = "simd128")))]
    for (i, a) in acc.iter_mut().enumerate() {
        *a = terms.iter().map(|&(xo, ho)| x[xo + i] * h[ho + i]).sum();
    }
}
