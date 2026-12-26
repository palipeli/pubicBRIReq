//! Steady-state PEQ kernel: every active band of consecutive PEQ ops, left and
//! right in one f64x2, several sections per frame loop.
//!
//! One section at a time leaves the CPU waiting on that section's own
//! recursion. Several per loop fill those waits with each other's work, and stay
//! in f64 between bands. Sections are the same DF1 filters with the same
//! states as the per-band path (`filter_lanes`), so blocks can switch between
//! the two (coefficient ramps use the per-band one).

use crate::{BState, Coefs, SILENCE_STATE_EPS};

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
    pub fn mul(a: V2, b: V2) -> V2 {
        f64x2_mul(a, b)
    }
    #[inline(always)]
    pub fn madd(a: V2, b: V2, c: V2) -> V2 {
        f64x2_add(f64x2_mul(a, b), c)
    }
    #[inline(always)]
    pub fn nmadd(a: V2, b: V2, c: V2) -> V2 {
        f64x2_sub(c, f64x2_mul(a, b))
    }
    #[inline]
    #[target_feature(enable = "relaxed-simd")]
    pub fn madd_relaxed(a: V2, b: V2, c: V2) -> V2 {
        f64x2_relaxed_madd(a, b, c)
    }
    #[inline]
    #[target_feature(enable = "relaxed-simd")]
    pub fn nmadd_relaxed(a: V2, b: V2, c: V2) -> V2 {
        f64x2_relaxed_nmadd(a, b, c)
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
    pub fn mul(a: V2, b: V2) -> V2 {
        [a[0] * b[0], a[1] * b[1]]
    }
    #[inline(always)]
    pub fn madd(a: V2, b: V2, c: V2) -> V2 {
        [a[0] * b[0] + c[0], a[1] * b[1] + c[1]]
    }
    #[inline(always)]
    pub fn nmadd(a: V2, b: V2, c: V2) -> V2 {
        [c[0] - a[0] * b[0], c[1] - a[1] * b[1]]
    }
}

pub use v::V2;

/// Where a lane's state lives: op index, index into that op's `states`.
pub type Slot = Option<(usize, usize)>;

#[derive(Clone, Copy)]
pub struct Section {
    b0: V2,
    b1: V2,
    b2: V2,
    a1: V2,
    a2: V2,
    x1: V2,
    x2: V2,
    y1: V2,
    y2: V2,
    slots: [Slot; 2],
}

/// Sections run per frame loop: as many as fit in 32 vector registers.
const GROUP: usize = 3;

macro_rules! run_group {
    ($name:ident, $madd:path, $nmadd:path $(, $feature:meta)?) => {
        $(#[$feature])?
        #[allow(unused_unsafe)]
        unsafe fn $name<const N: usize>(buf: &mut [V2], s: &mut [Section; N]) {
            // Transposed form: two state values per section instead of four, so
            // a whole group stays in registers. Entered from and left to the
            // DF1 history the per-band path uses.
            let zero = v::new(0.0, 0.0);
            let (mut b0, mut b1, mut b2, mut a1, mut a2) = ([zero; N], [zero; N], [zero; N], [zero; N], [zero; N]);
            let (mut s1, mut s2) = ([zero; N], [zero; N]);
            for k in 0..N {
                let c = &s[k];
                (b0[k], b1[k], b2[k], a1[k], a2[k]) = (c.b0, c.b1, c.b2, c.a1, c.a2);
                unsafe {
                    s2[k] = $nmadd(c.a2, c.y1, v::mul(c.b2, c.x1));
                    s1[k] = $nmadd(c.a2, c.y2, v::mul(c.b2, c.x2));
                    s1[k] = $nmadd(c.a1, c.y1, $madd(c.b1, c.x1, s1[k]));
                }
            }
            macro_rules! step {
                ($k:expr, $x:expr) => {{
                    let (k, x) = ($k, $x);
                    unsafe {
                        let y = $madd(b0[k], x, s1[k]);
                        s1[k] = $nmadd(a1[k], y, $madd(b1[k], x, s2[k]));
                        s2[k] = $nmadd(a2[k], y, v::mul(b2[k], x));
                        y
                    }
                }};
            }
            let (body, last) = buf.split_at_mut(buf.len().saturating_sub(2));
            for frame in body {
                let mut x = *frame;
                for k in 0..N {
                    x = step!(k, x);
                }
                *frame = x;
            }
            for frame in last {
                let mut x = *frame;
                for k in 0..N {
                    let y = step!(k, x);
                    (s[k].x2, s[k].x1) = (s[k].x1, x);
                    (s[k].y2, s[k].y1) = (s[k].y1, y);
                    x = y;
                }
                *frame = x;
            }
        }
    };
}

run_group!(group_plain, v::madd, v::nmadd);
#[cfg(all(target_arch = "wasm32", target_feature = "simd128"))]
run_group!(group_relaxed, v::madd_relaxed, v::nmadd_relaxed, target_feature(enable = "relaxed-simd"));

fn group<const N: usize>(buf: &mut [V2], s: &mut [Section; N]) {
    #[cfg(all(target_arch = "wasm32", target_feature = "simd128"))]
    if crate::relaxed_enabled() {
        return unsafe { group_relaxed(buf, s) };
    }
    unsafe { group_plain(buf, s) }
}

pub struct Cascade {
    sections: Vec<Section>,
    used: usize,
    next: [usize; 2],
    buf: Vec<V2>,
}

impl Cascade {
    /// `bands`: the most bands ever pushed between two `begin` calls.
    pub fn new(bands: usize, max_frames: usize) -> Cascade {
        let zero = v::new(0.0, 0.0);
        let one = v::new(1.0, 1.0);
        let empty = Section {
            b0: one, b1: zero, b2: zero, a1: zero, a2: zero,
            x1: zero, x2: zero, y1: zero, y2: zero,
            slots: [None; 2],
        };
        let frames = if bands == 0 { 0 } else { max_frames };
        Cascade { sections: vec![empty; bands], used: 0, next: [0; 2], buf: vec![zero; frames] }
    }

    pub fn begin(&mut self) {
        self.used = 0;
        self.next = [0; 2];
    }

    /// Adds a band on `count` channels from `first`. Left-only and right-only
    /// bands share sections: each channel keeps its own band order.
    pub fn push(&mut self, co: &Coefs, first: usize, count: usize, op: usize, base: usize, states: &[BState]) {
        let at = (first..first + count).map(|c| self.next[c]).max().unwrap_or(0);
        while self.used <= at {
            let (one, zero) = (v::new(1.0, 1.0), v::new(0.0, 0.0));
            self.sections[self.used] = Section {
                b0: one, b1: zero, b2: zero, a1: zero, a2: zero,
                x1: zero, x2: zero, y1: zero, y2: zero,
                slots: [None; 2],
            };
            self.used += 1;
        }
        let s = &mut self.sections[at];
        for c in 0..count {
            let lane = first + c;
            let st = &states[base + c];
            let set = |v: &mut V2, x: f64| {
                let (l, r) = v::lanes(*v);
                *v = if lane == 0 { v::new(x, r) } else { v::new(l, x) };
            };
            set(&mut s.b0, co.b0);
            set(&mut s.b1, co.b1);
            set(&mut s.b2, co.b2);
            set(&mut s.a1, co.a1);
            set(&mut s.a2, co.a2);
            set(&mut s.x1, st.x1);
            set(&mut s.x2, st.x2);
            set(&mut s.y1, st.y1);
            set(&mut s.y2, st.y2);
            s.slots[lane] = Some((op, base + c));
            self.next[lane] = at + 1;
        }
    }

    /// Filters both channels in place and hands each band's new state to `store`.
    pub fn run(&mut self, l: &mut [f32], r: &mut [f32], mut store: impl FnMut(usize, usize, BState)) {
        let sections = &mut self.sections[..self.used];
        if sections.is_empty() {
            return;
        }
        let silent = l.iter().chain(r.iter()).all(|&x| x == 0.0)
            && sections.iter().all(|s| {
                [s.x1, s.x2, s.y1, s.y2].iter().all(|&x| {
                    let (a, b) = v::lanes(x);
                    a.abs() < SILENCE_STATE_EPS && b.abs() < SILENCE_STATE_EPS
                })
            });
        if silent {
            for (op, i) in sections.iter().flat_map(|s| s.slots).flatten() {
                store(op, i, BState::default());
            }
            return;
        }
        let buf = &mut self.buf[..l.len()];
        for ((b, &x), &y) in buf.iter_mut().zip(l.iter()).zip(r.iter()) {
            *b = v::new(x as f64, y as f64);
        }
        let mut groups = sections.chunks_exact_mut(GROUP);
        for g in &mut groups {
            group::<GROUP>(buf, g.try_into().unwrap());
        }
        let rest = groups.into_remainder();
        match rest.len() {
            1 => group::<1>(buf, rest.try_into().unwrap()),
            2 => group::<2>(buf, rest.try_into().unwrap()),
            _ => {}
        }
        for ((b, x), y) in buf.iter().zip(l.iter_mut()).zip(r.iter_mut()) {
            let (a, c) = v::lanes(*b);
            (*x, *y) = (a as f32, c as f32);
        }
        for s in sections.iter() {
            let (x1, x2, y1, y2) = (v::lanes(s.x1), v::lanes(s.x2), v::lanes(s.y1), v::lanes(s.y2));
            if let Some((op, i)) = s.slots[0] {
                store(op, i, BState { x1: x1.0, x2: x2.0, y1: y1.0, y2: y2.0 });
            }
            if let Some((op, i)) = s.slots[1] {
                store(op, i, BState { x1: x1.1, x2: x2.1, y1: y1.1, y2: y2.1 });
            }
        }
    }
}
