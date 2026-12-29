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
        let half = x.len() / 2;
        let (a, b) = x.split_at(half);
        let (sum, difference) = y.split_at_mut(half);
        #[cfg(all(target_arch = "wasm32", target_feature = "simd128"))]
        {
            use core::arch::wasm32::*;
            let end = half & !3;
            let mut i = 0;
            while i < end {
                unsafe {
                    let av = v128_load(a.as_ptr().add(i) as *const v128);
                    let bv = v128_load(b.as_ptr().add(i) as *const v128);
                    v128_store(sum.as_mut_ptr().add(i) as *mut v128, f32x4_add(av, bv));
                    v128_store(difference.as_mut_ptr().add(i) as *mut v128, f32x4_sub(av, bv));
                }
                i += 4;
            }
            for i in end..half {
                sum[i] = a[i] + b[i];
                difference[i] = a[i] - b[i];
            }
        }
        #[cfg(not(all(target_arch = "wasm32", target_feature = "simd128")))]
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
        #[cfg(all(target_arch = "wasm32", target_feature = "simd128"))]
        {
            use core::arch::wasm32::*;
            #[inline(always)]
            unsafe fn store_transpose(dst: &mut [f32], u0: v128, u1: v128, u2: v128, u3: v128) {
                let t0 = i32x4_shuffle::<0, 4, 1, 5>(u0, u1);
                let t1 = i32x4_shuffle::<2, 6, 3, 7>(u0, u1);
                let t2 = i32x4_shuffle::<0, 4, 1, 5>(u2, u3);
                let t3 = i32x4_shuffle::<2, 6, 3, 7>(u2, u3);
                let p = dst.as_mut_ptr();
                v128_store(p as *mut v128, i32x4_shuffle::<0, 1, 4, 5>(t0, t2));
                v128_store(p.add(4) as *mut v128, i32x4_shuffle::<2, 3, 6, 7>(t0, t2));
                v128_store(p.add(8) as *mut v128, i32x4_shuffle::<0, 1, 4, 5>(t1, t3));
                v128_store(p.add(12) as *mut v128, i32x4_shuffle::<2, 3, 6, 7>(t1, t3));
            }
            for (g, (yr, yi)) in groups.enumerate() {
                let off = 4 * g;
                unsafe {
                    let ld = |s: &[f32]| v128_load(s.as_ptr().add(off) as *const v128);
                    let (a_r, b_r, c_r, d_r) = (ld(ar), ld(br), ld(cr), ld(dr));
                    let (a_i, b_i, c_i, d_i) = (ld(ai), ld(bi), ld(ci), ld(di));
                    let (acr, aci) = (f32x4_add(a_r, c_r), f32x4_add(a_i, c_i));
                    let (amr, ami) = (f32x4_sub(a_r, c_r), f32x4_sub(a_i, c_i));
                    let (bdr, bdi) = (f32x4_add(b_r, d_r), f32x4_add(b_i, d_i));
                    let (bmr, bmi) = (f32x4_sub(b_r, d_r), f32x4_sub(b_i, d_i));
                    let (u0r, u0i) = (f32x4_add(acr, bdr), f32x4_add(aci, bdi));
                    let (t1r, t1i) = (f32x4_add(amr, bmi), f32x4_sub(ami, bmr));
                    let (t2r, t2i) = (f32x4_sub(acr, bdr), f32x4_sub(aci, bdi));
                    let (t3r, t3i) = (f32x4_sub(amr, bmi), f32x4_add(ami, bmr));
                    let (w0, w1, w2, w3, w4, w5) = (ld(w[0]), ld(w[1]), ld(w[2]), ld(w[3]), ld(w[4]), ld(w[5]));
                    let (u1r, u1i) = (f32x4_sub(f32x4_mul(t1r, w0), f32x4_mul(t1i, w1)), f32x4_add(f32x4_mul(t1r, w1), f32x4_mul(t1i, w0)));
                    let (u2r, u2i) = (f32x4_sub(f32x4_mul(t2r, w2), f32x4_mul(t2i, w3)), f32x4_add(f32x4_mul(t2r, w3), f32x4_mul(t2i, w2)));
                    let (u3r, u3i) = (f32x4_sub(f32x4_mul(t3r, w4), f32x4_mul(t3i, w5)), f32x4_add(f32x4_mul(t3r, w5), f32x4_mul(t3i, w4)));
                    store_transpose(yr, u0r, u1r, u2r, u3r);
                    store_transpose(yi, u0i, u1i, u2i, u3i);
                }
            }
        }
        #[cfg(not(all(target_arch = "wasm32", target_feature = "simd128")))]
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
        #[cfg(all(target_arch = "wasm32", target_feature = "simd128"))]
        if stride >= 4 {
            use core::arch::wasm32::*;
            let (w0, w1, w2, w3, w4, w5) = (
                f32x4_splat(w[0]), f32x4_splat(w[1]), f32x4_splat(w[2]),
                f32x4_splat(w[3]), f32x4_splat(w[4]), f32x4_splat(w[5]),
            );
            let mut q = 0;
            while q + 4 <= stride {
                unsafe {
                    let ld = |s: &[f32]| v128_load(s.as_ptr().add(q) as *const v128);
                    let st = |s: &mut [f32], v: v128| v128_store(s.as_mut_ptr().add(q) as *mut v128, v);
                    let (a_r, b_r, c_r, d_r) = (ld(ar), ld(br), ld(cr), ld(dr));
                    let (a_i, b_i, c_i, d_i) = (ld(ai), ld(bi), ld(ci), ld(di));
                    let (acr, aci) = (f32x4_add(a_r, c_r), f32x4_add(a_i, c_i));
                    let (amr, ami) = (f32x4_sub(a_r, c_r), f32x4_sub(a_i, c_i));
                    let (bdr, bdi) = (f32x4_add(b_r, d_r), f32x4_add(b_i, d_i));
                    let (bmr, bmi) = (f32x4_sub(b_r, d_r), f32x4_sub(b_i, d_i));
                    st(r0, f32x4_add(acr, bdr));
                    st(i0, f32x4_add(aci, bdi));
                    let (t1r, t1i) = (f32x4_add(amr, bmi), f32x4_sub(ami, bmr));
                    let (t2r, t2i) = (f32x4_sub(acr, bdr), f32x4_sub(aci, bdi));
                    let (t3r, t3i) = (f32x4_sub(amr, bmi), f32x4_add(ami, bmr));
                    st(r1, f32x4_sub(f32x4_mul(t1r, w0), f32x4_mul(t1i, w1)));
                    st(i1, f32x4_add(f32x4_mul(t1r, w1), f32x4_mul(t1i, w0)));
                    st(r2, f32x4_sub(f32x4_mul(t2r, w2), f32x4_mul(t2i, w3)));
                    st(i2, f32x4_add(f32x4_mul(t2r, w3), f32x4_mul(t2i, w2)));
                    st(r3, f32x4_sub(f32x4_mul(t3r, w4), f32x4_mul(t3i, w5)));
                    st(i3, f32x4_add(f32x4_mul(t3r, w5), f32x4_mul(t3i, w4)));
                }
                q += 4;
            }
            for q in q..stride {
                let (r, i) = butterfly([ar[q], br[q], cr[q], dr[q]], [ai[q], bi[q], ci[q], di[q]]);
                (r0[q], i0[q]) = (r[0], i[0]);
                (r1[q], i1[q]) = (r[1] * w[0] - i[1] * w[1], r[1] * w[1] + i[1] * w[0]);
                (r2[q], i2[q]) = (r[2] * w[2] - i[2] * w[3], r[2] * w[3] + i[2] * w[2]);
                (r3[q], i3[q]) = (r[3] * w[4] - i[3] * w[5], r[3] * w[5] + i[3] * w[4]);
            }
            continue;
        }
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
        #[cfg(all(target_arch = "wasm32", target_feature = "simd128"))]
        {
            use core::arch::wasm32::*;
            let end = block & !3;
            let mut n = 0;
            while n < end {
                unsafe {
                    let f = v128_load(first.as_ptr().add(n) as *const v128);
                    let s = v128_load(second.as_ptr().add(n) as *const v128);
                    let c = v128_load(cos.as_ptr().add(n) as *const v128);
                    let sn = v128_load(sin.as_ptr().add(n) as *const v128);
                    v128_store(re.as_mut_ptr().add(n) as *mut v128, f32x4_add(f32x4_mul(f, c), f32x4_mul(s, sn)));
                    v128_store(im.as_mut_ptr().add(n) as *mut v128, f32x4_sub(f32x4_mul(f, sn), f32x4_mul(s, c)));
                }
                n += 4;
            }
            for n in end..block {
                re[n] = first[n] * cos[n] + second[n] * sin[n];
                im[n] = first[n] * sin[n] - second[n] * cos[n];
            }
        }
        #[cfg(not(all(target_arch = "wasm32", target_feature = "simd128")))]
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
        #[cfg(all(target_arch = "wasm32", target_feature = "simd128"))]
        {
            use core::arch::wasm32::*;
            let end = block & !3;
            let mut n = 0;
            while n < end {
                unsafe {
                    let r = v128_load(re.as_ptr().add(n) as *const v128);
                    let m = v128_load(im.as_ptr().add(n) as *const v128);
                    let c = v128_load(cos.as_ptr().add(n) as *const v128);
                    let sn = v128_load(sin.as_ptr().add(n) as *const v128);
                    v128_store(out.as_mut_ptr().add(n) as *mut v128, f32x4_sub(f32x4_mul(r, sn), f32x4_mul(m, c)));
                }
                n += 4;
            }
            for n in end..block {
                out[n] = re[n] * sin[n] - im[n] * cos[n];
            }
        }
        #[cfg(not(all(target_arch = "wasm32", target_feature = "simd128")))]
        for n in 0..block {
            out[n] = re[n] * sin[n] - im[n] * cos[n];
        }
    }
}

/// True if any sample in `s` is non-zero (SIMD128-accelerated on wasm32).
#[inline]
fn any_nonzero(s: &[f32]) -> bool {
    #[cfg(all(target_arch = "wasm32", target_feature = "simd128"))]
    unsafe {
        use core::arch::wasm32::*;
        let zero = f32x4_splat(0.0);
        let p = s.as_ptr();
        let n = s.len();
        let mut i = 0;
        while i + 8 <= n {
            let v0 = v128_load(p.add(i) as *const v128);
            let v1 = v128_load(p.add(i + 4) as *const v128);
            if v128_any_true(v128_or(f32x4_ne(v0, zero), f32x4_ne(v1, zero))) {
                return true;
            }
            i += 8;
        }
        while i < n {
            if *p.add(i) != 0.0 {
                return true;
            }
            i += 1;
        }
        return false;
    }
    #[cfg(not(all(target_arch = "wasm32", target_feature = "simd128")))]
    s.iter().any(|&x| x != 0.0)
}

#[inline]
fn scale_copy(dst: &mut [f32], src: &[f32], gain: f32) {
    if gain == 0.0 {
        dst.fill(0.0);
        return;
    }
    if gain == 1.0 {
        dst.copy_from_slice(src);
        return;
    }
    #[cfg(all(target_arch = "wasm32", target_feature = "simd128"))]
    unsafe {
        use core::arch::wasm32::*;
        let n = dst.len();
        let gv = f32x4_splat(gain);
        let mut i = 0;
        let end = n & !3;
        while i < end {
            let v = v128_load(src.as_ptr().add(i) as *const v128);
            v128_store(dst.as_mut_ptr().add(i) as *mut v128, f32x4_mul(v, gv));
            i += 4;
        }
        for i in end..n {
            dst[i] = src[i] * gain;
        }
        return;
    }
    #[cfg(not(all(target_arch = "wasm32", target_feature = "simd128")))]
    for (o, &x) in dst.iter_mut().zip(src) {
        *o = x * gain;
    }
}

/// Pack planar `(re[0..n], im[0..n])` into 4-bin interleaved groups `[re0..3, im0..3, ...]`.
#[inline]
fn pack_x(planar: &[f32], packed: &mut [f32]) {
    let n = planar.len() / 2;
    let (re, im) = planar.split_at(n);
    let groups = n / 4;
    #[cfg(all(target_arch = "wasm32", target_feature = "simd128"))]
    unsafe {
        use core::arch::wasm32::*;
        let (rp, ip, dst) = (re.as_ptr(), im.as_ptr(), packed.as_mut_ptr());
        for g in 0..groups {
            v128_store(dst.add(8 * g) as *mut v128, v128_load(rp.add(4 * g) as *const v128));
            v128_store(dst.add(8 * g + 4) as *mut v128, v128_load(ip.add(4 * g) as *const v128));
        }
        return;
    }
    #[cfg(not(all(target_arch = "wasm32", target_feature = "simd128")))]
    for g in 0..groups {
        packed[8 * g..8 * g + 4].copy_from_slice(&re[4 * g..4 * g + 4]);
        packed[8 * g + 4..8 * g + 8].copy_from_slice(&im[4 * g..4 * g + 4]);
    }
}

/// Pack left and right planar IR spectra into 4-bin interleaved quads `[hlr, hli, hrr, hri]`.
fn pack_h_lr(hl: &[f32], hr: &[f32]) -> Spectrum {
    let n = hl.len() / 2;
    let (hlr, hli) = hl.split_at(n);
    let (hrr, hri) = hr.split_at(n);
    let mut out = vec![0.0f32; 4 * n].into_boxed_slice();
    for g in 0..n / 4 {
        out[16 * g..16 * g + 4].copy_from_slice(&hlr[4 * g..4 * g + 4]);
        out[16 * g + 4..16 * g + 8].copy_from_slice(&hli[4 * g..4 * g + 4]);
        out[16 * g + 8..16 * g + 12].copy_from_slice(&hrr[4 * g..4 * g + 4]);
        out[16 * g + 12..16 * g + 16].copy_from_slice(&hri[4 * g..4 * g + 4]);
    }
    out
}

/// Unpack one ear (`ear == 0` left, `ear == 1` right) from packed `[alr, ali, arr, ari]` into planar `(re, im)`.
#[inline]
fn unpack_acc(acc_lr: &[f32], planar: &mut [f32], ear: usize) {
    let n = planar.len() / 2;
    let (re, im) = planar.split_at_mut(n);
    let groups = n / 4;
    let eo = ear * 8;
    #[cfg(all(target_arch = "wasm32", target_feature = "simd128"))]
    unsafe {
        use core::arch::wasm32::*;
        let (src, rp, ip) = (acc_lr.as_ptr().add(eo), re.as_mut_ptr(), im.as_mut_ptr());
        for g in 0..groups {
            v128_store(rp.add(4 * g) as *mut v128, v128_load(src.add(16 * g) as *const v128));
            v128_store(ip.add(4 * g) as *mut v128, v128_load(src.add(16 * g + 4) as *const v128));
        }
        return;
    }
    #[cfg(not(all(target_arch = "wasm32", target_feature = "simd128")))]
    for g in 0..groups {
        re[4 * g..4 * g + 4].copy_from_slice(&acc_lr[16 * g + eo..16 * g + eo + 4]);
        im[4 * g..4 * g + 4].copy_from_slice(&acc_lr[16 * g + eo + 4..16 * g + eo + 8]);
    }
}

/// Fused L+R spectral accumulation over L1-resident tiles (`TILE_G = 128` 4-bin groups = 8 KB).
/// Streams 1 term per pass (only 2 contiguous DRAM/L2 streams: `x` and `h`, 10 live vector regs
/// so zero spills), loading each input spectrum `x` once for both ears and zero-initializing on
/// the first term (no `fill` pass).
#[inline]
fn accumulate_lr_tiled(acc_lr: &mut [f32], terms: &[(*const f32, *const f32)], groups: usize) {
    const TILE_G: usize = 128;
    #[cfg(all(target_arch = "wasm32", target_feature = "simd128"))]
    unsafe {
        use core::arch::wasm32::*;
        let ap = acc_lr.as_mut_ptr();
        let Some((&(x0, h0), rest)) = terms.split_first() else {
            return;
        };
        for start in (0..groups).step_by(TILE_G) {
            let end = (start + TILE_G).min(groups);
            for g in start..end {
                let xp = x0.add(8 * g);
                let hp = h0.add(16 * g);
                let xr = v128_load(xp as *const v128);
                let xi = v128_load(xp.add(4) as *const v128);
                let hlr = v128_load(hp as *const v128);
                let hli = v128_load(hp.add(4) as *const v128);
                let hrr = v128_load(hp.add(8) as *const v128);
                let hri = v128_load(hp.add(12) as *const v128);
                let p = ap.add(16 * g);
                v128_store(p as *mut v128, f32x4_sub(f32x4_mul(xr, hlr), f32x4_mul(xi, hli)));
                v128_store(p.add(4) as *mut v128, f32x4_add(f32x4_mul(xr, hli), f32x4_mul(xi, hlr)));
                v128_store(p.add(8) as *mut v128, f32x4_sub(f32x4_mul(xr, hrr), f32x4_mul(xi, hri)));
                v128_store(p.add(12) as *mut v128, f32x4_add(f32x4_mul(xr, hri), f32x4_mul(xi, hrr)));
            }
            for &(x, h) in rest {
                for g in start..end {
                    let xp = x.add(8 * g);
                    let hp = h.add(16 * g);
                    let p = ap.add(16 * g);
                    let xr = v128_load(xp as *const v128);
                    let xi = v128_load(xp.add(4) as *const v128);
                    let hlr = v128_load(hp as *const v128);
                    let hli = v128_load(hp.add(4) as *const v128);
                    let hrr = v128_load(hp.add(8) as *const v128);
                    let hri = v128_load(hp.add(12) as *const v128);
                    let alr = f32x4_add(v128_load(p as *const v128), f32x4_sub(f32x4_mul(xr, hlr), f32x4_mul(xi, hli)));
                    let ali = f32x4_add(v128_load(p.add(4) as *const v128), f32x4_add(f32x4_mul(xr, hli), f32x4_mul(xi, hlr)));
                    let arr = f32x4_add(v128_load(p.add(8) as *const v128), f32x4_sub(f32x4_mul(xr, hrr), f32x4_mul(xi, hri)));
                    let ari = f32x4_add(v128_load(p.add(12) as *const v128), f32x4_add(f32x4_mul(xr, hri), f32x4_mul(xi, hrr)));
                    v128_store(p as *mut v128, alr);
                    v128_store(p.add(4) as *mut v128, ali);
                    v128_store(p.add(8) as *mut v128, arr);
                    v128_store(p.add(12) as *mut v128, ari);
                }
            }
        }
        return;
    }
    #[cfg(not(all(target_arch = "wasm32", target_feature = "simd128")))]
    unsafe {
        acc_lr.fill(0.0);
        for start in (0..groups).step_by(TILE_G) {
            let end = (start + TILE_G).min(groups);
            for &(x, h) in terms {
                for g in start..end {
                    let xp = x.add(8 * g);
                    let hp = h.add(16 * g);
                    let ap = acc_lr.as_mut_ptr().add(16 * g);
                    for lane in 0..4 {
                        let (xr, xi) = (*xp.add(lane), *xp.add(4 + lane));
                        let (hlr, hli) = (*hp.add(lane), *hp.add(4 + lane));
                        let (hrr, hri) = (*hp.add(8 + lane), *hp.add(12 + lane));
                        *ap.add(lane) += xr * hlr - xi * hli;
                        *ap.add(4 + lane) += xr * hli + xi * hlr;
                        *ap.add(8 + lane) += xr * hrr - xi * hri;
                        *ap.add(12 + lane) += xr * hri + xi * hrr;
                    }
                }
            }
        }
    }
}

struct Speaker {
    /// Active L+R IR partitions, packed as 4-bin quads `[hlr, hli, hrr, hri]` with delay in blocks.
    pairs: Vec<(usize, Spectrum)>,
    /// Input spectra, a ring over blocks packed as 4-bin pairs `[xr, xi]`; `false` where silent.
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
    /// Scratch planar spectrum (`2 * block`) for forward/inverse FFT.
    tmp_spec: Spectrum,
    /// Packed L+R accumulator (`4 * block`) laid out as 4-bin quads `[alr, ali, arr, ari]`.
    acc_lr: Spectrum,
    /// Reused active `(packed_x, packed_h_lr)` term pointer list (zero allocations in `process`).
    terms: Vec<(*const f32, *const f32)>,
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
            let mut pairs = Vec::new();
            if !is_lfe[index] {
                let (ir_l, ir_r) = pair.split_at(taps);
                let num_parts = taps.div_ceil(block);
                let mut spec_l = empty();
                let mut spec_r = empty();
                for delay in 0..num_parts {
                    let from = delay * block;
                    let to = (from + block).min(taps);
                    let part_l = &ir_l[from..to];
                    let part_r = &ir_r[from..to];
                    let keep_l = part_l.iter().map(|&v| f64::from(v) * f64::from(v)).sum::<f64>() > energy * PRUNE;
                    let keep_r = part_r.iter().map(|&v| f64::from(v) * f64::from(v)).sum::<f64>() > energy * PRUNE;
                    if !keep_l && !keep_r {
                        continue;
                    }
                    if keep_l {
                        time.fill(0.0);
                        for (t, &v) in time.iter_mut().zip(part_l) {
                            *t = (f64::from(v) * scale) as f32;
                        }
                        transform.forward(&time, &mut spec_l);
                    } else {
                        spec_l.fill(0.0);
                    }
                    if keep_r {
                        time.fill(0.0);
                        for (t, &v) in time.iter_mut().zip(part_r) {
                            *t = (f64::from(v) * scale) as f32;
                        }
                        transform.forward(&time, &mut spec_r);
                    } else {
                        spec_r.fill(0.0);
                    }
                    partitions = partitions.max(delay + 1);
                    pairs.push((delay, pack_h_lr(&spec_l, &spec_r)));
                }
            }
            speakers.push(Speaker { pairs, history: Vec::new(), window: Vec::new(), gain: 0.0 });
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
            tmp_spec: empty(),
            acc_lr: vec![0.0f32; 4 * block].into_boxed_slice(),
            terms: Vec::with_capacity(count * partitions),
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
                scale_copy(now, source, to);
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
                    if !self.lowpasses[k].idle() || any_nonzero(source) {
                        for (i, (o, &x)) in now.iter_mut().zip(source).enumerate() {
                            *o += self.lowpasses[k].run(x) * (from + step * (i + 1) as f32);
                        }
                    }
                    self.lfe_gains[k] = to;
                }
            }
            let (sounding, spectrum) = &mut speaker.history[self.at];
            *sounding = any_nonzero(&speaker.window);
            if *sounding {
                self.transform.forward(&speaker.window, &mut self.tmp_spec);
                pack_x(&self.tmp_spec, spectrum);
            }
        }
        self.terms.clear();
        for speaker in &self.speakers {
            for (delay, h) in &speaker.pairs {
                let (active, x) = &speaker.history[(self.at + self.partitions - delay) % self.partitions];
                if *active {
                    self.terms.push((x.as_ptr(), h.as_ptr()));
                }
            }
        }
        if self.terms.is_empty() {
            left[..n].fill(0.0);
            right[..n].fill(0.0);
            return;
        }
        accumulate_lr_tiled(&mut self.acc_lr, &self.terms, n / 4);
        unpack_acc(&self.acc_lr, &mut self.tmp_spec, 0);
        self.transform.inverse(&mut self.tmp_spec, &mut left[..n]);
        unpack_acc(&self.acc_lr, &mut self.tmp_spec, 1);
        self.transform.inverse(&mut self.tmp_spec, &mut right[..n]);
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
