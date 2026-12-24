//! Closed form of the LF high-pass on a 256-sample HRIR cell.
//!
//! Past the cell the filtered signal is a sum of `nb` fixed decaying modes
//! `phi_b`, so it is fully described by its first 256 samples plus `nb`
//! coefficients, both linear in the cell. The spectrum is then evaluated as
//! a 512-sample body (the mode tail faded out by a Hann taper) plus the
//! complementary, slowly varying remainder, which only reaches the lowest
//! `LF_BINS` bins.

use crate::fft::{Complex, FftCache};
use crate::session::HRIR;

/// Bins (of 65536) that receive the remainder; its spectrum is < -110 dB above.
pub const LF_BINS: usize = 4096;
pub const BODY: usize = 2 * HRIR;

pub struct RingDown {
    pub nb: usize,
    /// Column-major `[256][256 + nb]`: cell sample -> head samples, mode coefs.
    map: Vec<f32>,
    /// `[nb][256]`: tapered modes over samples 256..512.
    body: Vec<f32>,
    /// `[nb][nb]`: inner products of the modes over all time.
    gram: Vec<f64>,
    /// `[nb][LF_BINS]`: spectra of the remainder modes.
    pub lf: Vec<Vec<Complex<f32>>>,
}

type C64 = (f64, f64);

fn cpow(p: C64, m: f64) -> C64 {
    let r = p.0.hypot(p.1).powf(m);
    let (s, c) = (p.1.atan2(p.0) * m).sin_cos();
    (r * c, r * s)
}

fn biquads(buf: &mut [f64], sos: &[f64], reverse: bool) {
    for s in sos.chunks_exact(5) {
        let (mut z1, mut z2) = (0.0f64, 0.0f64);
        let mut step = |v: &mut f64| {
            let x = *v;
            let y = s[0] * x + z1;
            z1 = s[1] * x - s[3] * y + z2;
            z2 = s[2] * x - s[4] * y;
            *v = y;
        };
        if reverse {
            buf.iter_mut().rev().for_each(&mut step);
        } else {
            buf.iter_mut().for_each(&mut step);
        }
    }
}

impl RingDown {
    /// `None` if the filter has no accurate modal form (caller filters directly).
    pub fn new(cache: &mut FftCache, sos: &[f64], fb: bool) -> Option<RingDown> {
        let mut poles: Vec<C64> = Vec::new(); // one per conjugate pair
        for s in sos.chunks_exact(5) {
            let (a1, a2) = (s[3], s[4]);
            let q = a1 * a1 - 4.0 * a2;
            if q < 0.0 {
                poles.push((-a1 / 2.0, (-q).sqrt() / 2.0));
            } else if a2 == 0.0 {
                poles.push((-a1, 0.0));
            } else {
                poles.push(((-a1 + q.sqrt()) / 2.0, 0.0));
                poles.push(((-a1 - q.sqrt()) / 2.0, 0.0));
            }
        }
        let slowest = poles.iter().map(|p| -p.0.hypot(p.1).ln()).fold(f64::INFINITY, f64::min);
        let widest = poles.iter().map(|p| (1.0 - p.0).hypot(p.1)).fold(0.0, f64::max);
        if poles.is_empty() || !(slowest > 5e-4) {
            return None;
        }
        let phi = |m: f64| -> Vec<f64> {
            let mut v = Vec::new();
            for &p in &poles {
                let z = cpow(p, m);
                v.push(z.0);
                if p.1 != 0.0 {
                    v.push(z.1);
                }
            }
            v
        };
        let nb = phi(1.0).len();
        if nb > 16 {
            return None;
        }

        // Impulse response h[m], m >= 0 (even in m when zero-phase).
        let len = ((45.0 / slowest).ceil() as usize).max(4 * HRIR);
        let mut h = vec![0.0f64; len];
        h[0] = 1.0;
        biquads(&mut h, sos, false);
        if fb {
            biquads(&mut h, sos, true);
        }

        // Least-squares modal amplitudes, h[m] = sum_b amp_b phi_b(m) for m >= 1.
        let stride = ((0.4 / widest).round() as usize).max(1);
        let mut a = vec![vec![0.0f64; nb + 1]; nb];
        for i in 0..10 * nb {
            let m = 1 + i * stride;
            if m >= len {
                break;
            }
            let f = phi(m as f64);
            for r in 0..nb {
                for c in 0..nb {
                    a[r][c] += f[r] * f[c];
                }
                a[r][nb] += f[r] * h[m];
            }
        }
        for c in 0..nb {
            let p = (c..nb).max_by(|&x, &y| a[x][c].abs().total_cmp(&a[y][c].abs()))?;
            a.swap(c, p);
            for r in 0..nb {
                if r != c {
                    let f = a[r][c] / a[c][c];
                    for k in c..=nb {
                        a[r][k] -= f * a[c][k];
                    }
                }
            }
        }
        let amp: Vec<f64> = (0..nb).map(|i| a[i][nb] / a[i][i]).collect();
        let fit = |m: usize| phi(m as f64).iter().zip(&amp).map(|(f, a)| f * a).sum::<f64>();
        if (1..len.min(4000)).step_by(7).any(|m| !((h[m] - fit(m)).abs() < 1e-10)) {
            return None;
        }

        // Response to an impulse at sample k: zero-phase filtering mirrors the
        // cell around sample 0 (scipy 'even' padding).
        let rows = HRIR + nb;
        let mut map = vec![0.0f32; HRIR * rows];
        for k in 0..HRIR {
            let col = &mut map[k * rows..(k + 1) * rows];
            for (n, v) in col[..HRIR].iter_mut().enumerate() {
                *v = if fb {
                    (h[n.abs_diff(k)] + if k > 0 { h[n + k] } else { 0.0 }) as f32
                } else if n >= k {
                    h[n - k] as f32
                } else {
                    0.0
                };
            }
            let mut b = 0;
            for &p in &poles {
                let mut z = cpow(p, (HRIR - k) as f64);
                if fb && k > 0 {
                    let y = cpow(p, (HRIR + k) as f64);
                    z = (z.0 + y.0, z.1 + y.1);
                }
                if p.1 != 0.0 {
                    let (ar, ai) = (amp[b], amp[b + 1]);
                    col[HRIR + b] = (ar * z.0 + ai * z.1) as f32;
                    col[HRIR + b + 1] = (ai * z.0 - ar * z.1) as f32;
                    b += 2;
                } else {
                    col[HRIR + b] = (amp[b] * z.0) as f32;
                    b += 1;
                }
            }
        }

        let mut body = vec![0.0f32; nb * HRIR];
        let mut rest = vec![vec![0.0f32; 65536]; nb];
        let mut gram = vec![0.0f64; nb * nb];
        for i in 0..65536 - HRIR {
            let taper = if i < HRIR {
                0.5 + 0.5 * (std::f64::consts::PI * i as f64 / HRIR as f64).cos()
            } else {
                0.0
            };
            if i as f64 * slowest > 45.0 {
                break;
            }
            let modes = phi(i as f64);
            for (b, &v) in modes.iter().enumerate() {
                for (g, w) in gram[b * nb..(b + 1) * nb].iter_mut().zip(&modes) {
                    *g += v * w;
                }
                rest[b][HRIR + i] = (v * (1.0 - taper)) as f32;
                if i < HRIR {
                    body[b * HRIR + i] = (v * taper) as f32;
                }
            }
        }
        let mut spec = vec![Complex::new(0.0f32, 0.0); 32769];
        let lf = rest
            .iter()
            .map(|r| {
                cache.rfft_c(r, 65536, &mut spec);
                spec[..LF_BINS].to_vec()
            })
            .collect();
        Some(RingDown {
            nb,
            map,
            body,
            gram,
            lf,
        })
    }

    /// Filter `g * cell`: writes the tapered 512-sample body and the `nb` mode
    /// coefficients; returns the L2 norms of the filtered cell's first 256
    /// samples and of everything after them (slightly rounded up).
    pub fn apply(&self, cell: &[f32], g: f32, body: &mut [f32], coef: &mut [f32]) -> [f64; 2] {
        let rows = HRIR + self.nb;
        let mut acc = [0.0f32; HRIR + 16];
        let acc = &mut acc[..rows];
        for (col, &v) in self.map.chunks_exact(rows).zip(cell) {
            let v = v * g;
            for (a, &m) in acc.iter_mut().zip(col) {
                *a += m * v;
            }
        }
        let (head, tail) = body[..BODY].split_at_mut(HRIR);
        head.copy_from_slice(&acc[..HRIR]);
        coef[..self.nb].copy_from_slice(&acc[HRIR..]);
        tail.fill(0.0);
        let mut energy = 0.0f64;
        for (b, (&c, mode)) in coef.iter().zip(self.body.chunks_exact(HRIR)).enumerate() {
            for (t, &m) in tail.iter_mut().zip(mode) {
                *t += c * m;
            }
            let row = &self.gram[b * self.nb..(b + 1) * self.nb];
            energy += c as f64 * row.iter().zip(coef.iter()).map(|(g, &d)| g * d as f64).sum::<f64>();
        }
        let head = crate::dsp::l2_norm(head);
        // The floor covers f32 rounding of nearly cancelling coefficients.
        [head * 1.0001, energy.max(0.0).sqrt() * 1.001 + 1e-5 * head]
    }
}
