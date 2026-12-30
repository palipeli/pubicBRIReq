//! The convolver's transforms and spectral products, in f32x4.
//!
//! Made for convolution only: spectra stay in the scrambled (bit-reversed) order the
//! forward transform ends in, so neither direction sorts them, and every pass works in
//! place. Real and imaginary parts are vectors of their own, which leaves shuffles to
//! the innermost pass alone.
//!
//! Layout: element pairs (re, im) of `V`, four bins each. Four of them are a cell of 16
//! bins, where vector j, lane i holds place 4 i + j of the scrambled order.

pub use v::V;

#[cfg(all(target_arch = "wasm32", target_feature = "simd128"))]
mod v {
    pub use core::arch::wasm32::v128 as V;
    use core::arch::wasm32::*;
    #[inline(always)]
    pub fn splat(x: f32) -> V {
        f32x4_splat(x)
    }
    #[inline(always)]
    pub unsafe fn load_u(ptr: *const f32) -> V {
        v128_load(ptr as *const v128)
    }
    #[inline(always)]
    pub unsafe fn store_u(ptr: *mut f32, val: V) {
        v128_store(ptr as *mut v128, val)
    }
    #[inline(always)]
    pub fn from(x: [f32; 4]) -> V {
        f32x4(x[0], x[1], x[2], x[3])
    }
    #[inline(always)]
    pub fn array(x: V) -> [f32; 4] {
        // SAFETY: same size, any bits are valid.
        unsafe { core::mem::transmute(x) }
    }
    #[inline(always)]
    pub fn add(a: V, b: V) -> V {
        f32x4_add(a, b)
    }
    #[inline(always)]
    pub fn sub(a: V, b: V) -> V {
        f32x4_sub(a, b)
    }
    #[inline(always)]
    pub fn mul(a: V, b: V) -> V {
        f32x4_mul(a, b)
    }
    /// a b + c
    #[inline(always)]
    pub fn madd(a: V, b: V, c: V) -> V {
        f32x4_add(f32x4_mul(a, b), c)
    }
    /// c - a b
    #[inline(always)]
    pub fn nmadd(a: V, b: V, c: V) -> V {
        f32x4_sub(c, f32x4_mul(a, b))
    }
    #[inline]
    #[target_feature(enable = "relaxed-simd")]
    pub fn madd_relaxed(a: V, b: V, c: V) -> V {
        f32x4_relaxed_madd(a, b, c)
    }
    #[inline]
    #[target_feature(enable = "relaxed-simd")]
    pub fn nmadd_relaxed(a: V, b: V, c: V) -> V {
        f32x4_relaxed_nmadd(a, b, c)
    }
    #[inline(always)]
    pub fn reverse(a: V) -> V {
        i32x4_shuffle::<3, 2, 1, 0>(a, a)
    }
    #[inline(always)]
    pub fn transpose([a, b, c, d]: [V; 4]) -> [V; 4] {
        let (p, q) = (i32x4_shuffle::<0, 4, 1, 5>(a, b), i32x4_shuffle::<2, 6, 3, 7>(a, b));
        let (r, s) = (i32x4_shuffle::<0, 4, 1, 5>(c, d), i32x4_shuffle::<2, 6, 3, 7>(c, d));
        [
            i64x2_shuffle::<0, 2>(p, r),
            i64x2_shuffle::<1, 3>(p, r),
            i64x2_shuffle::<0, 2>(q, s),
            i64x2_shuffle::<1, 3>(q, s),
        ]
    }
}

#[cfg(not(all(target_arch = "wasm32", target_feature = "simd128")))]
mod v {
    pub type V = [f32; 4];
    fn each(f: impl Fn(usize) -> f32) -> V {
        core::array::from_fn(f)
    }
    pub fn splat(x: f32) -> V {
        [x; 4]
    }
    pub unsafe fn load_u(ptr: *const f32) -> V {
        *(ptr as *const [f32; 4])
    }
    pub unsafe fn store_u(ptr: *mut f32, val: V) {
        *(ptr as *mut [f32; 4]) = val;
    }
    pub fn from(x: [f32; 4]) -> V {
        x
    }
    pub fn array(x: V) -> [f32; 4] {
        x
    }
    pub fn add(a: V, b: V) -> V {
        each(|i| a[i] + b[i])
    }
    pub fn sub(a: V, b: V) -> V {
        each(|i| a[i] - b[i])
    }
    pub fn mul(a: V, b: V) -> V {
        each(|i| a[i] * b[i])
    }
    pub fn madd(a: V, b: V, c: V) -> V {
        each(|i| a[i] * b[i] + c[i])
    }
    pub fn nmadd(a: V, b: V, c: V) -> V {
        each(|i| c[i] - a[i] * b[i])
    }
    pub fn reverse(a: V) -> V {
        [a[3], a[2], a[1], a[0]]
    }
    pub fn transpose(m: [V; 4]) -> [V; 4] {
        core::array::from_fn(|i| each(|j| m[j][i]))
    }
}

pub fn zero() -> V {
    v::splat(0.0)
}

/// Vectors of a spectrum of `n` bins.
pub fn vectors(n: usize) -> usize {
    n / 2
}

/// The twiddles t, t^2, t^3 of each block, [re, im] each, four blocks to a row. Block b
/// has the same ones in every pass of every size.
pub struct Twiddles(Vec<[V; 6]>);

impl Twiddles {
    /// For transforms of up to `n` bins.
    pub fn new(n: usize) -> Twiddles {
        let rows = n / 16;
        Twiddles(
            (0..rows)
                .map(|row| {
                    let lanes: [[f32; 6]; 4] = core::array::from_fn(|lane| {
                        let b = (4 * row + lane) as u32;
                        // The bits of b behind the binary point, in reverse: turns.
                        let turn = b.reverse_bits() as f64 / 4294967296.0;
                        core::array::from_fn(|i| {
                            let angle = -core::f64::consts::TAU * turn * (i / 2 + 1) as f64 / 4.0;
                            (if i % 2 == 0 { angle.cos() } else { angle.sin() }) as f32
                        })
                    });
                    core::array::from_fn(|i| v::from(core::array::from_fn(|lane| lanes[lane][i])))
                })
                .collect(),
        )
    }

    #[inline(always)]
    fn block(&self, b: usize) -> [V; 6] {
        let row = self.0[b / 4].as_ptr() as *const f32;
        // SAFETY: a row is 6 vectors of 4.
        core::array::from_fn(|i| v::splat(unsafe { *row.add(4 * i + b % 4) }))
    }
}

type C = (V, V);

#[inline(always)]
fn plus(a: C, b: C) -> C {
    (v::add(a.0, b.0), v::add(a.1, b.1))
}
#[inline(always)]
fn minus(a: C, b: C) -> C {
    (v::sub(a.0, b.0), v::sub(a.1, b.1))
}
/// a + i b and a - i b
#[inline(always)]
fn turned(a: C, b: C) -> (C, C) {
    ((v::sub(a.0, b.1), v::add(a.1, b.0)), (v::add(a.0, b.1), v::sub(a.1, b.0)))
}

macro_rules! kernels {
    ($forward:ident, $inverse:ident, $products:ident, $madd:path, $nmadd:path $(, $feature:meta)?) => {
        /// In place, from time order to scrambled bins.
        $(#[$feature])?
        #[allow(unused_unsafe)]
        fn $forward(z: &mut [V], tw: &Twiddles) {
            let pairs = z.len() / 2;
            assert!(pairs.is_power_of_two() && pairs >= 4 && tw.0.len() * 4 >= pairs);
            let p = z.as_mut_ptr();
            // SAFETY (all of it): every index is below `pairs`.
            let get = |i: usize| -> C { unsafe { (*p.add(2 * i), *p.add(2 * i + 1)) } };
            let set = |i: usize, x: C| unsafe { (*p.add(2 * i), *p.add(2 * i + 1)) = x };
            macro_rules! times {
                ($a:expr, $re:expr, $im:expr) => {{
                    let a = $a;
                    unsafe { ($nmadd(a.1, $im, v::mul(a.0, $re)), $madd(a.0, $im, v::mul(a.1, $re))) }
                }};
            }
            let mut size = pairs;
            if size.trailing_zeros() % 2 == 1 {
                size /= 2;
                for j in 0..size {
                    let (a, b) = (get(j), get(j + size));
                    set(j, plus(a, b));
                    set(j + size, minus(a, b));
                }
            }
            while size > 1 {
                let quarter = size / 4;
                // block == 0 has unity twiddles (1, 0): skip all three complex multiplies.
                for j in 0..quarter {
                    let (a0, a1, a2, a3) = (get(j), get(j + quarter), get(j + 2 * quarter), get(j + 3 * quarter));
                    let (s0, s1, s2, d) = (plus(a0, a2), minus(a0, a2), plus(a1, a3), minus(a1, a3));
                    let (c3, c2) = turned(s1, d);
                    set(j, plus(s0, s2));
                    set(j + quarter, minus(s0, s2));
                    set(j + 2 * quarter, c2);
                    set(j + 3 * quarter, c3);
                }
                for block in 1..pairs / size {
                    let t = tw.block(block);
                    let at = block * size;
                    for j in at..at + quarter {
                        let (a0, a1, a2, a3) = (get(j), get(j + quarter), get(j + 2 * quarter), get(j + 3 * quarter));
                        let (b1, b2, b3) = (times!(a1, t[0], t[1]), times!(a2, t[2], t[3]), times!(a3, t[4], t[5]));
                        let (s0, s1, s2, d) = (plus(a0, b2), minus(a0, b2), plus(b1, b3), minus(b1, b3));
                        let (c3, c2) = turned(s1, d);
                        set(j, plus(s0, s2));
                        set(j + quarter, minus(s0, s2));
                        set(j + 2 * quarter, c2);
                        set(j + 3 * quarter, c3);
                    }
                }
                size = quarter;
            }
            // Blocks of four bins: four of them side by side.
            for (cell, t) in (0..pairs).step_by(4).zip(&tw.0) {
                let (x0, x1, x2, x3) = (get(cell), get(cell + 1), get(cell + 2), get(cell + 3));
                let re = v::transpose([x0.0, x1.0, x2.0, x3.0]);
                let im = v::transpose([x0.1, x1.1, x2.1, x3.1]);
                let b1 = times!((re[1], im[1]), t[0], t[1]);
                let b2 = times!((re[2], im[2]), t[2], t[3]);
                let b3 = times!((re[3], im[3]), t[4], t[5]);
                let a0 = (re[0], im[0]);
                let (s0, s1, s2, d) = (plus(a0, b2), minus(a0, b2), plus(b1, b3), minus(b1, b3));
                let (c3, c2) = turned(s1, d);
                set(cell, plus(s0, s2));
                set(cell + 1, minus(s0, s2));
                set(cell + 2, c2);
                set(cell + 3, c3);
            }
        }

        /// From scrambled bins to time order, not scaled. Only the second half of the
        /// result is made, in its place; the first is left as it happens to be.
        $(#[$feature])?
        #[allow(unused_unsafe)]
        fn $inverse(z: &mut [V], tw: &Twiddles) {
            let pairs = z.len() / 2;
            assert!(pairs.is_power_of_two() && pairs >= 4 && tw.0.len() * 4 >= pairs);
            let p = z.as_mut_ptr();
            // SAFETY (all of it): every index is below `pairs`.
            let get = |i: usize| -> C { unsafe { (*p.add(2 * i), *p.add(2 * i + 1)) } };
            let set = |i: usize, x: C| unsafe { (*p.add(2 * i), *p.add(2 * i + 1)) = x };
            // By the conjugate.
            macro_rules! times {
                ($a:expr, $re:expr, $im:expr) => {{
                    let a = $a;
                    unsafe { ($madd(a.1, $im, v::mul(a.0, $re)), $nmadd(a.0, $im, v::mul(a.1, $re))) }
                }};
            }
            for (cell, t) in (0..pairs).step_by(4).zip(&tw.0) {
                let (c0, c1, c2, c3) = (get(cell), get(cell + 1), get(cell + 2), get(cell + 3));
                let (s0, s1, s2, s3) = (plus(c0, c1), minus(c0, c1), plus(c2, c3), minus(c2, c3));
                let (b1, b3) = turned(s1, s3);
                let a0 = plus(s0, s2);
                let (a1, a2, a3) = (times!(b1, t[0], t[1]), times!(minus(s0, s2), t[2], t[3]), times!(b3, t[4], t[5]));
                let re = v::transpose([a0.0, a1.0, a2.0, a3.0]);
                let im = v::transpose([a0.1, a1.1, a2.1, a3.1]);
                for k in 0..4 {
                    set(cell + k, (re[k], im[k]));
                }
            }
            let mut quarter = 1;
            while quarter * 8 <= pairs {
                let size = 4 * quarter;
                // block == 0 has unity twiddles (1, 0): skip all three complex multiplies.
                for j in 0..quarter {
                    let (c0, c1, c2, c3) = (get(j), get(j + quarter), get(j + 2 * quarter), get(j + 3 * quarter));
                    let (s0, s1, s2, s3) = (plus(c0, c1), minus(c0, c1), plus(c2, c3), minus(c2, c3));
                    let (b1, b3) = turned(s1, s3);
                    set(j, plus(s0, s2));
                    set(j + quarter, b1);
                    set(j + 2 * quarter, minus(s0, s2));
                    set(j + 3 * quarter, b3);
                }
                for block in 1..pairs / size {
                    let t = tw.block(block);
                    let at = block * size;
                    for j in at..at + quarter {
                        let (c0, c1, c2, c3) = (get(j), get(j + quarter), get(j + 2 * quarter), get(j + 3 * quarter));
                        let (s0, s1, s2, s3) = (plus(c0, c1), minus(c0, c1), plus(c2, c3), minus(c2, c3));
                        let (b1, b3) = turned(s1, s3);
                        set(j, plus(s0, s2));
                        set(j + quarter, times!(b1, t[0], t[1]));
                        set(j + 2 * quarter, times!(minus(s0, s2), t[2], t[3]));
                        set(j + 3 * quarter, times!(b3, t[4], t[5]));
                    }
                }
                quarter = size;
            }
            // The last pass has one block, without twiddles.
            if quarter * 2 == pairs {
                for j in 0..quarter {
                    set(j + quarter, minus(get(j), get(j + quarter)));
                }
            } else {
                for j in 0..quarter {
                    let (c0, c1, c2, c3) = (get(j), get(j + quarter), get(j + 2 * quarter), get(j + 3 * quarter));
                    let (_, b3) = turned(minus(c0, c1), minus(c2, c3));
                    set(j + 2 * quarter, minus(plus(c0, c1), plus(c2, c3)));
                    set(j + 3 * quarter, b3);
                }
            }
        }

        /// `a` = sum of x h.0 and `c` = sum of x h.1 over all `terms`: offsets of the
        /// spectra in `x` and of the interleaved pairs of spectra in `h`.
        /// Tiled over L1-resident `TILE` chunks, 2 terms per pass (matches E-core & P-core
        /// stream prefetchers), with first-pair zero-init hoisted to avoid `fill` + first load.
        $(#[$feature])?
        #[allow(unused_unsafe)]
        fn $products(a: &mut [V], c: &mut [V], x: &[V], h: &[[V; 4]], terms: &[(usize, usize)]) {
            const TILE: usize = 64;
            let pairs = a.len() / 2;
            assert!(c.len() == a.len());
            for &(xo, ho) in terms {
                assert!(xo + 2 * pairs <= x.len() && ho + pairs <= h.len());
            }
            if terms.is_empty() {
                a.fill(zero());
                c.fill(zero());
                return;
            }
            // SAFETY: i < pairs, checked for every term above.
            macro_rules! add {
                ($term:expr, $i:expr, $s:expr) => {
                    unsafe {
                        let (xo, ho) = $term;
                        let (re, im) = (*x.get_unchecked(xo + 2 * $i), *x.get_unchecked(xo + 2 * $i + 1));
                        let [ar, ai, cr, ci] = *h.get_unchecked(ho + $i);
                        $s.0 = $nmadd(im, ai, $madd(re, ar, $s.0));
                        $s.1 = $madd(im, ar, $madd(re, ai, $s.1));
                        $s.2 = $nmadd(im, ci, $madd(re, cr, $s.2));
                        $s.3 = $madd(im, cr, $madd(re, ci, $s.3));
                    }
                };
            }
            let ap = a.as_mut_ptr();
            let cp = c.as_mut_ptr();
            for start in (0..pairs).step_by(TILE) {
                let end = (start + TILE).min(pairs);
                let mut two = terms.chunks_exact(2);
                if let Some(first) = two.next() {
                    let (t0, t1) = (first[0], first[1]);
                    for i in start..end {
                        let (a, c) = unsafe { (ap.add(2 * i), cp.add(2 * i)) };
                        let mut s = (zero(), zero(), zero(), zero());
                        add!(t0, i, s);
                        add!(t1, i, s);
                        unsafe { (*a, *a.add(1), *c, *c.add(1)) = s };
                    }
                    for t in &mut two {
                        let (t0, t1) = (t[0], t[1]);
                        for i in start..end {
                            let (a, c) = unsafe { (ap.add(2 * i), cp.add(2 * i)) };
                            let mut s = unsafe { (*a, *a.add(1), *c, *c.add(1)) };
                            add!(t0, i, s);
                            add!(t1, i, s);
                            unsafe { (*a, *a.add(1), *c, *c.add(1)) = s };
                        }
                    }
                    for &t in two.remainder() {
                        for i in start..end {
                            let (a, c) = unsafe { (ap.add(2 * i), cp.add(2 * i)) };
                            let mut s = unsafe { (*a, *a.add(1), *c, *c.add(1)) };
                            add!(t, i, s);
                            unsafe { (*a, *a.add(1), *c, *c.add(1)) = s };
                        }
                    }
                } else if let Some(&t0) = two.remainder().first() {
                    for i in start..end {
                        let (a, c) = unsafe { (ap.add(2 * i), cp.add(2 * i)) };
                        let mut s = (zero(), zero(), zero(), zero());
                        add!(t0, i, s);
                        unsafe { (*a, *a.add(1), *c, *c.add(1)) = s };
                    }
                }
            }
        }
    };
}

kernels!(forward_plain, inverse_plain, products_plain, v::madd, v::nmadd);
#[cfg(all(target_arch = "wasm32", target_feature = "simd128"))]
kernels!(forward_relaxed, inverse_relaxed, products_relaxed, v::madd_relaxed, v::nmadd_relaxed, target_feature(enable = "relaxed-simd"));

macro_rules! choose {
    ($plain:ident, $relaxed:ident, $($arg:expr),*) => {{
        #[cfg(all(target_arch = "wasm32", target_feature = "simd128"))]
        if crate::relaxed_enabled() {
            // SAFETY: the host checked for relaxed SIMD.
            return unsafe { $relaxed($($arg),*) };
        }
        $plain($($arg),*)
    }};
}

pub fn forward(z: &mut [V], tw: &Twiddles) {
    choose!(forward_plain, forward_relaxed, z, tw)
}

pub fn inverse(z: &mut [V], tw: &Twiddles) {
    choose!(inverse_plain, inverse_relaxed, z, tw)
}

pub fn products(a: &mut [V], c: &mut [V], x: &[V], h: &[[V; 4]], terms: &[(usize, usize)]) {
    choose!(products_plain, products_relaxed, a, c, x, h, terms)
}

/// `a[k] += conj(c[-k])`. In scrambled order -k is the place of k counted from the other
/// end of its octave (1, 2-3, 4-7, 8-15, ...).
pub fn add_mirrored(a: &mut [V], c: &[V]) {
    let cells = a.len() / 8;
    assert!(c.len() == a.len());
    // The first cell has the octaves below 16.
    let place = |x: &[V], p: usize| {
        let at = |im: usize| v::array(x[2 * (p % 4) + im])[p / 4];
        (at(0), at(1))
    };
    let mut first = [[[0.0f32; 4]; 2]; 4];
    for p in 0..16usize {
        let mirror = if p < 2 { p } else { (3 << p.ilog2()) - 1 - p };
        let ((re, im), (cr, ci)) = (place(a, p), place(c, mirror));
        first[p % 4][0][p / 4] = re + cr;
        first[p % 4][1][p / 4] = im - ci;
    }
    for (j, [re, im]) in first.into_iter().enumerate() {
        (a[2 * j], a[2 * j + 1]) = (v::from(re), v::from(im));
    }
    let mut octave = 1;
    while octave < cells {
        let to = a[8 * octave..16 * octave].chunks_exact_mut(2);
        let from = c[8 * octave..16 * octave].chunks_exact(2).rev();
        for (a, c) in to.zip(from) {
            a[0] = v::add(a[0], v::reverse(c[0]));
            a[1] = v::sub(a[1], v::reverse(c[1]));
        }
        octave *= 2;
    }
}

/// Time samples as real and imaginary parts, from pair `at` on.
pub fn load(z: &mut [V], at: usize, re: &[f32], im: &[f32]) {
    let to = z[2 * at..].chunks_exact_mut(2);
    for ((z, re), im) in to.zip(re.chunks_exact(4)).zip(im.chunks_exact(4)) {
        // SAFETY: chunks_exact(4) guarantees 4 contiguous f32s.
        unsafe {
            z[0] = v::load_u(re.as_ptr());
            z[1] = v::load_u(im.as_ptr());
        }
    }
}

/// Adds time samples from pair `at` on.
pub fn unload(z: &[V], at: usize, re: &mut [f32], im: &mut [f32]) {
    let from = z[2 * at..].chunks_exact(2);
    for ((z, re), im) in from.zip(re.chunks_exact_mut(4)).zip(im.chunks_exact_mut(4)) {
        // SAFETY: chunks_exact_mut(4) guarantees 4 contiguous f32s.
        unsafe {
            v::store_u(re.as_mut_ptr(), v::add(v::load_u(re.as_ptr()), z[0]));
            v::store_u(im.as_mut_ptr(), v::add(v::load_u(im.as_ptr()), z[1]));
        }
    }
}

/// `out += (re + i im) * h`, into one of the two spectra (0 or 1) of the pairs.
pub fn add_scaled(out: &mut [[V; 4]], which: usize, (re, im): (f32, f32), h: &[V]) {
    let (re, im) = (v::splat(re), v::splat(im));
    for (o, h) in out.iter_mut().zip(h.chunks_exact(2)) {
        o[2 * which] = v::add(o[2 * which], v::nmadd(im, h[1], v::mul(re, h[0])));
        o[2 * which + 1] = v::add(o[2 * which + 1], v::madd(im, h[0], v::mul(re, h[1])));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn signal(n: usize) -> Vec<(f32, f32)> {
        (0..n).map(|i| (((i * 7919) % 1009) as f32 / 1009.0 - 0.5, ((i * 104729) % 997) as f32 / 997.0 - 0.5)).collect()
    }

    fn pack(x: &[(f32, f32)]) -> Vec<V> {
        let mut z = vec![zero(); vectors(x.len())];
        let (re, im): (Vec<f32>, Vec<f32>) = x.iter().copied().unzip();
        load(&mut z, 0, &re, &im);
        z
    }

    /// Bin k of a scrambled spectrum.
    fn bin(z: &[V], n: usize, k: usize) -> (f64, f64) {
        let p = k.reverse_bits() >> (usize::BITS - n.ilog2());
        let (cell, j, lane) = (p / 16, p % 4, p % 16 / 4);
        let at = |im: usize| v::array(z[8 * cell + 2 * j + im])[lane] as f64;
        (at(0), at(1))
    }

    #[test]
    fn forward_is_the_transform() {
        for n in [16usize, 32, 256, 512] {
            let (x, tw) = (signal(n), Twiddles::new(512));
            let mut z = pack(&x);
            forward(&mut z, &tw);
            for k in 0..n {
                let (mut re, mut im) = (0.0f64, 0.0f64);
                for (i, x) in x.iter().enumerate() {
                    let (s, c) = (-core::f64::consts::TAU * ((i * k) % n) as f64 / n as f64).sin_cos();
                    re += x.0 as f64 * c - x.1 as f64 * s;
                    im += x.0 as f64 * s + x.1 as f64 * c;
                }
                let got = bin(&z, n, k);
                assert!((got.0 - re).abs() + (got.1 - im).abs() < 2e-4, "{n} bin {k}: {got:?} {re} {im}");
            }
        }
    }

    #[test]
    fn inverse_gives_the_second_half() {
        for n in [16usize, 32, 256, 512, 8192] {
            let (x, tw) = (signal(n), Twiddles::new(n));
            let mut z = pack(&x);
            forward(&mut z, &tw);
            inverse(&mut z, &tw);
            let (mut re, mut im) = (vec![0.0; n / 2], vec![0.0; n / 2]);
            unload(&z, n / 8, &mut re, &mut im);
            for i in 0..n / 2 {
                let (r, m) = (re[i] / n as f32 - x[n / 2 + i].0, im[i] / n as f32 - x[n / 2 + i].1);
                assert!(r.abs() + m.abs() < 1e-6, "{n} sample {i}: {r} {m}");
            }
        }
    }

    #[test]
    fn mirrored_is_the_conjugate_of_minus_k() {
        for n in [16usize, 64, 256] {
            let (a, c) = (pack(&signal(n)), pack(&signal(2 * n)[n..]));
            let mut sum = a.clone();
            add_mirrored(&mut sum, &c);
            for k in 0..n {
                let (a, c, s) = (bin(&a, n, k), bin(&c, n, (n - k) % n), bin(&sum, n, k));
                assert!((a.0 + c.0 - s.0).abs() + (a.1 - c.1 - s.1).abs() < 1e-6, "{n} bin {k}");
            }
        }
    }
}
