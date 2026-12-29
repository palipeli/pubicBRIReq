//! Steady-state PEQ kernel: every active band of consecutive PEQ ops, left and
//! right in one f64x2, four bands per frame loop.
//!
//! Same filters as the per-band path (`filter_lanes`), which runs while coefficients
//! ramp, in a form that costs four multiply-adds a band and no register copies (on the
//! efficiency cores, where background tabs run, a copy costs as much as a
//! multiply-add). With H = (b0 + b1 z + b2 z^2) / (1 + a1 z + a2 z^2), z one frame:
//!   w = x - a1 w1 - a2 w2;   y = w2 + (b1/b2) w1 + (b0/b2) w
//! which leaves out the factor b2. All those factors make one gain at the end.
//! Each band of a group works a frame behind the one before, so within a turn none
//! waits for another.
//!
//! The filters stay loaded between blocks. `settle` hands their history back to the
//! ops before anything else may read or change them.

use crate::{block_all_zero, BState, Coefs, SILENCE_STATE_EPS};

#[cfg(all(target_arch = "wasm32", target_feature = "simd128"))]
mod v {
    pub use core::arch::wasm32::v128 as V2;
    use core::arch::wasm32::*;
    #[inline(always)]
    pub fn new(a: f64, b: f64) -> V2 {
        f64x2(a, b)
    }
    #[inline(always)]
    pub fn lanes(v: V2) -> (f64, f64) {
        (f64x2_extract_lane::<0>(v), f64x2_extract_lane::<1>(v))
    }
    #[inline(always)]
    pub fn madd(a: V2, b: V2, c: V2) -> V2 {
        f64x2_add(f64x2_mul(a, b), c)
    }
    #[inline]
    #[target_feature(enable = "relaxed-simd")]
    pub fn madd_relaxed(a: V2, b: V2, c: V2) -> V2 {
        f64x2_relaxed_madd(a, b, c)
    }
    #[inline(always)]
    pub fn both(x: f64) -> V2 {
        f64x2_splat(x)
    }
    /// Two channels side by side, in f64.
    pub fn widen(l: &[f32], r: &[f32], out: &mut [V2]) {
        assert!(l.len() == out.len() && r.len() == out.len());
        let whole = out.len() & !3;
        for i in (0..whole).step_by(4) {
            // SAFETY: i + 4 <= len.
            unsafe {
                let (a, b) = (v128_load(l.as_ptr().add(i) as *const V2), v128_load(r.as_ptr().add(i) as *const V2));
                let (lo, hi) = (i32x4_shuffle::<0, 4, 1, 5>(a, b), i32x4_shuffle::<2, 6, 3, 7>(a, b));
                let o = out.as_mut_ptr().add(i);
                *o = f64x2_promote_low_f32x4(lo);
                *o.add(1) = f64x2_promote_low_f32x4(i64x2_shuffle::<1, 1>(lo, lo));
                *o.add(2) = f64x2_promote_low_f32x4(hi);
                *o.add(3) = f64x2_promote_low_f32x4(i64x2_shuffle::<1, 1>(hi, hi));
            }
        }
        for i in whole..out.len() {
            out[i] = f64x2(l[i] as f64, r[i] as f64);
        }
    }
    /// The reverse, with a gain.
    pub fn narrow(from: &[V2], gain: V2, l: &mut [f32], r: &mut [f32]) {
        assert!(l.len() == from.len() && r.len() == from.len());
        let whole = from.len() & !3;
        for i in (0..whole).step_by(4) {
            // SAFETY: i + 4 <= len.
            unsafe {
                let x = |k: usize| f32x4_demote_f64x2_zero(f64x2_mul(*from.as_ptr().add(i + k), gain));
                let (a, b) = (i64x2_shuffle::<0, 2>(x(0), x(1)), i64x2_shuffle::<0, 2>(x(2), x(3)));
                v128_store(l.as_mut_ptr().add(i) as *mut V2, i32x4_shuffle::<0, 2, 4, 6>(a, b));
                v128_store(r.as_mut_ptr().add(i) as *mut V2, i32x4_shuffle::<1, 3, 5, 7>(a, b));
            }
        }
        for i in whole..from.len() {
            let (a, b) = lanes(f64x2_mul(from[i], gain));
            (l[i], r[i]) = (a as f32, b as f32);
        }
    }
}

#[cfg(not(all(target_arch = "wasm32", target_feature = "simd128")))]
mod v {
    pub type V2 = [f64; 2];
    #[inline(always)]
    pub fn new(a: f64, b: f64) -> V2 {
        [a, b]
    }
    #[inline(always)]
    pub fn lanes(v: V2) -> (f64, f64) {
        (v[0], v[1])
    }
    #[inline(always)]
    pub fn madd(a: V2, b: V2, c: V2) -> V2 {
        [a[0] * b[0] + c[0], a[1] * b[1] + c[1]]
    }
    #[inline(always)]
    pub fn both(x: f64) -> V2 {
        [x, x]
    }
    pub fn widen(l: &[f32], r: &[f32], out: &mut [V2]) {
        for ((o, &l), &r) in out.iter_mut().zip(l).zip(r) {
            *o = [l as f64, r as f64];
        }
    }
    pub fn narrow(from: &[V2], gain: V2, l: &mut [f32], r: &mut [f32]) {
        for ((x, l), r) in from.iter().zip(l).zip(r) {
            (*l, *r) = ((x[0] * gain[0]) as f32, (x[1] * gain[1]) as f32);
        }
    }
}

pub use v::V2;

pub fn zero() -> V2 {
    v::both(0.0)
}

/// Where a lane's state lives: op index, index into that op's `states`.
pub type Slot = Option<(usize, usize)>;

/// Coefficients are divided by b2, and a1, a2 negated. The signal in a section is
/// smaller than the true one by the gains left out so far.
#[derive(Clone, Copy)]
struct Section {
    a1: V2,
    a2: V2,
    b0: V2,
    b1: V2,
    w1: V2,
    w2: V2,
    x1: V2,
    x2: V2,
    y1: V2,
    y2: V2,
    gain_in: [f64; 2],
    gain_out: [f64; 2],
    slots: [Slot; 2],
}

/// A lane without a band: poles and zeros that cancel, because b2 must not be 0.
const REST: f64 = 0.5;

impl Section {
    fn rest() -> Section {
        let zero = v::both(0.0);
        Section {
            a1: zero, a2: v::both(-REST), b0: v::both(1.0 / REST), b1: zero,
            w1: zero, w2: zero, x1: zero, x2: zero, y1: zero, y2: zero,
            gain_in: [1.0; 2], gain_out: [1.0; 2], slots: [None; 2],
        }
    }
}

/// Sections run per frame loop: as many as fit in 32 vector registers.
const GROUP: usize = 4;

macro_rules! run_group {
    ($name:ident, $one:ident, $madd:path $(, $feature:meta)?) => {
        /// A few frames of one section in place; keeps its last inputs and outputs.
        $(#[$feature])?
        #[allow(unused_unsafe)]
        fn $one(buf: &mut [V2], s: &mut Section) {
            for frame in buf {
                let x = *frame;
                let (w, y);
                unsafe {
                    w = $madd(s.a1, s.w1, $madd(s.a2, s.w2, x));
                    y = $madd(s.b0, w, $madd(s.b1, s.w1, s.w2));
                }
                (s.w2, s.w1) = (s.w1, w);
                (s.x2, s.x1, s.y2, s.y1) = (s.x1, x, s.y1, y);
                *frame = y;
            }
        }

        $(#[$feature])?
        #[allow(unused_unsafe)]
        fn $name<const N: usize>(buf: &mut [V2], s: &mut [Section; N]) {
            // The last two frames of every section go through `one`.
            let Some(end) = buf.len().checked_sub(2).filter(|&end| end >= 2 * N) else {
                for s in s {
                    $one(buf, s);
                }
                return;
            };
            let zero = v::both(0.0);
            let (mut a1, mut a2, mut b0, mut b1) = ([zero; N], [zero; N], [zero; N], [zero; N]);
            let (mut w1, mut w2, mut y) = ([zero; N], [zero; N], [zero; N]);
            for k in 0..N {
                let c = &mut s[k];
                $one(&mut buf[..N - 1 - k], c);
                if k + 1 < N {
                    y[k] = buf[N - 2 - k];
                }
                (a1[k], a2[k], b0[k], b1[k], w1[k], w2[k]) = (c.a1, c.a2, c.b0, c.b1, c.w1, c.w2);
            }
            macro_rules! turn {
                ($i:expr) => {{
                    // SAFETY: N <= $i + 1 <= end < buf.len().
                    let input = unsafe { *buf.get_unchecked($i) };
                    for k in (0..N).rev() {
                        let x = if k == 0 { input } else { y[k - 1] };
                        unsafe {
                            let w = $madd(a1[k], w1[k], $madd(a2[k], w2[k], x));
                            y[k] = $madd(b0[k], w, $madd(b1[k], w1[k], w2[k]));
                            (w2[k], w1[k]) = (w1[k], w);
                        }
                    }
                    unsafe { *buf.get_unchecked_mut($i + 1 - N) = y[N - 1] };
                }};
            }
            let mut i = N - 1;
            // Registers change roles every turn, which costs copies only at the end of a pass.
            while i + 8 <= end {
                turn!(i);
                turn!(i + 1);
                turn!(i + 2);
                turn!(i + 3);
                turn!(i + 4);
                turn!(i + 5);
                turn!(i + 6);
                turn!(i + 7);
                i += 8;
            }
            while i < end {
                turn!(i);
                i += 1;
            }
            for k in 0..N {
                (s[k].w1, s[k].w2) = (w1[k], w2[k]);
                if k > 0 {
                    buf[end - k] = y[k - 1];
                }
                $one(&mut buf[end - k..], &mut s[k]);
            }
        }
    };
}

run_group!(group_plain, one_plain, v::madd);
#[cfg(all(target_arch = "wasm32", target_feature = "simd128"))]
run_group!(group_relaxed, one_relaxed, v::madd_relaxed, target_feature(enable = "relaxed-simd"));

fn group<const N: usize>(buf: &mut [V2], s: &mut [Section]) {
    let s: &mut [Section; N] = s.try_into().unwrap();
    #[cfg(all(target_arch = "wasm32", target_feature = "simd128"))]
    if crate::relaxed_enabled() {
        // SAFETY: the host checked for relaxed SIMD.
        return unsafe { group_relaxed::<N>(buf, s) };
    }
    group_plain::<N>(buf, s)
}

/// The two past values of w that go on as this history of inputs and outputs does.
fn history(c: &Coefs, st: &BState) -> (f64, f64) {
    // What the history adds to the next two outputs, and the same from w1 and w2.
    let s1 = c.b1 * st.x1 + c.b2 * st.x2 - c.a1 * st.y1 - c.a2 * st.y2;
    let s2 = c.b2 * st.x1 - c.a2 * st.y1;
    let (p, q) = (c.b1 - c.b0 * c.a1, c.b2 - c.b0 * c.a2);
    let r = c.a1 * q - c.a2 * p;
    let (det, size) = (p * r - q * q, p * p + 2.0 * q * q + r * r);
    if size == 0.0 {
        return (0.0, 0.0);
    }
    // A pole on a zero (tilt has one) leaves a part of the past that nobody hears: then
    // the shortest of all solutions.
    let single = det.abs() < 1e-11 * size;
    let solve = |s1: f64, s2: f64| {
        if single { ((p * s1 + q * s2) / size, (q * s1 + r * s2) / size) } else { ((s1 * r - s2 * q) / det, (p * s2 - q * s1) / det) }
    };
    let (w1, w2) = solve(s1, s2);
    let (e1, e2) = solve(s1 - (p * w1 + q * w2), s2 - (q * w1 + r * w2));
    (w1 + e1, w2 + e2)
}

pub struct Cascade {
    sections: Vec<Section>,
    used: usize,
    next: [usize; 2],
    gain: [f64; 2],
    loaded: bool,
}

impl Cascade {
    /// `bands`: the most bands ever pushed between two `begin` calls.
    pub fn new(bands: usize) -> Cascade {
        Cascade { sections: vec![Section::rest(); bands], used: 0, next: [0; 2], gain: [1.0; 2], loaded: false }
    }

    pub fn loaded(&self) -> bool {
        self.loaded
    }

    pub fn begin(&mut self) {
        (self.used, self.next, self.gain, self.loaded) = (0, [0; 2], [1.0; 2], true);
    }

    /// Adds a band on `count` channels from `first`. Left-only and right-only
    /// bands share sections: each channel keeps its own band order.
    pub fn push(&mut self, co: &Coefs, first: usize, count: usize, op: usize, base: usize, states: &[BState]) {
        let at = (first..first + count).map(|c| self.next[c]).max().unwrap_or(0);
        while self.used <= at {
            self.sections[self.used] = Section::rest();
            self.used += 1;
        }
        // A b2 of 0 is made one that is 180 dB down.
        let floor = 1e-9 * co.b0.abs().max(co.b1.abs()).max(f64::MIN_POSITIVE);
        let b2 = if co.b2.abs() < floor { floor.copysign(co.b2) } else { co.b2 };
        let s = &mut self.sections[at];
        for c in 0..count {
            let lane = first + c;
            let st = &states[base + c];
            let gain_in = self.gain[lane] * REST.powi((at - self.next[lane]) as i32);
            let gain_out = gain_in * b2;
            let (w1, w2) = history(co, st);
            let set = |v: &mut V2, x: f64| {
                let (l, r) = v::lanes(*v);
                *v = if lane == 0 { v::new(x, r) } else { v::new(l, x) };
            };
            set(&mut s.a1, -co.a1);
            set(&mut s.a2, -co.a2);
            set(&mut s.b0, co.b0 / b2);
            set(&mut s.b1, co.b1 / b2);
            set(&mut s.w1, w1 / gain_in);
            set(&mut s.w2, w2 / gain_in);
            set(&mut s.x1, st.x1 / gain_in);
            set(&mut s.x2, st.x2 / gain_in);
            set(&mut s.y1, st.y1 / gain_out);
            set(&mut s.y2, st.y2 / gain_out);
            (s.gain_in[lane], s.gain_out[lane]) = (gain_in, gain_out);
            s.slots[lane] = Some((op, base + c));
            self.gain[lane] = gain_out;
            self.next[lane] = at + 1;
        }
    }

    /// A gain after the bands pushed so far.
    pub fn push_gain(&mut self, gain: f64, first: usize, count: usize) {
        for lane in first..first + count {
            self.gain[lane] *= gain;
        }
    }

    /// Hands each band's history to `store`; the filters have to be loaded again.
    pub fn settle(&mut self, mut store: impl FnMut(usize, usize, BState)) {
        if !core::mem::take(&mut self.loaded) {
            return;
        }
        for s in &self.sections[..self.used] {
            let [x1, x2, y1, y2] = [s.x1, s.x2, s.y1, s.y2].map(|x| <[f64; 2]>::from(v::lanes(x)));
            for lane in 0..2 {
                if let Some((op, i)) = s.slots[lane] {
                    let (gi, go) = (s.gain_in[lane], s.gain_out[lane]);
                    store(op, i, BState { x1: x1[lane] * gi, x2: x2[lane] * gi, y1: y1[lane] * go, y2: y2[lane] * go });
                }
            }
        }
    }

    /// All filters have faded out.
    fn silent(&self) -> bool {
        self.sections[..self.used].iter().all(|s| {
            [(s.x1, s.gain_in), (s.x2, s.gain_in), (s.y1, s.gain_out), (s.y2, s.gain_out)].into_iter().all(|(x, gain)| {
                let (l, r) = v::lanes(x);
                (l * gain[0]).abs() < SILENCE_STATE_EPS && (r * gain[1]).abs() < SILENCE_STATE_EPS
            })
        })
    }

    /// Filters both channels in place and scales them, with `buf` (as long) to work in.
    pub fn run(&mut self, l: &mut [f32], r: &mut [f32], after: [f64; 2], buf: &mut [V2]) {
        let gain: [f64; 2] = core::array::from_fn(|c| after[c] * self.gain[c] * REST.powi((self.used - self.next[c]) as i32));
        if self.used == 0 && gain == [1.0; 2] {
            return;
        }
        // Before they fade into denormals, which are slow.
        if block_all_zero(l) && block_all_zero(r) && self.silent() {
            let zero = zero();
            for s in &mut self.sections[..self.used] {
                (s.w1, s.w2, s.x1, s.x2, s.y1, s.y2) = (zero, zero, zero, zero, zero, zero);
            }
            return;
        }
        let buf = &mut buf[..l.len()];
        v::widen(l, r, buf);
        let mut groups = self.sections[..self.used].chunks_exact_mut(GROUP);
        for g in &mut groups {
            group::<GROUP>(buf, g);
        }
        let rest = groups.into_remainder();
        match rest.len() {
            1 => group::<1>(buf, rest),
            2 => group::<2>(buf, rest),
            3 => group::<3>(buf, rest),
            _ => {}
        }
        v::narrow(buf, v::new(gain[0], gain[1]), l, r);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::biquad_df1;

    /// Loaded, settled and loaded again after every block, the filters go on as plain
    /// DF1 ones do.
    #[test]
    fn settles_and_loads_without_a_trace() {
        let shelf = |cos: f64, gain: f64, low| crate::design_shelf(cos, (1.0 - cos * cos).sqrt(), gain, low);
        let sets = [
            vec![shelf(0.993, -3.0, true), shelf(0.993, 3.0, false)],
            vec![shelf(0.99999, 12.0, true)],
            vec![shelf(0.5, 9.0, false), shelf(0.9, -20.0, true), shelf(-0.9, 6.0, false)],
        ];
        for coefs in sets {
            let mut states = vec![BState::default(); 2 * coefs.len()];
            let mut plain = states.clone();
            let mut cascade = Cascade::new(coefs.len());
            let mut buf = vec![zero(); 256];
            for block in 0..40 {
                let input: Vec<f32> = (0..256).map(|i| ((block * 256 + i) as f32 * 0.05).sin() + ((i * 7919) % 101) as f32 / 101.0).collect();
                let (mut l, mut r) = (input.clone(), input.iter().map(|x| -0.5 * x).collect::<Vec<_>>());
                cascade.begin();
                for (i, co) in coefs.iter().enumerate() {
                    cascade.push(co, 0, 2, 0, 2 * i, &states);
                }
                cascade.run(&mut l, &mut r, [1.0; 2], &mut buf);
                cascade.settle(|_, slot, state| states[slot] = state);
                for (i, x) in input.iter().enumerate() {
                    let y = coefs.iter().enumerate().fold(*x as f64, |x, (k, co)| biquad_df1(x, co, &mut plain[2 * k]));
                    assert!((y - l[i] as f64).abs() < 1e-5, "{} sections, block {block}, frame {i}: {y} {}", coefs.len(), l[i]);
                }
            }
        }
    }
}
