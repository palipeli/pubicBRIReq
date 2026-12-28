//! Vectorised loops over samples (SIMD128 through `wide`).

use wide::f32x8;

/// Highest absolute sample.
pub fn peak(samples: &[f32]) -> f32 {
    let (blocks, rest) = samples.as_chunks::<8>();
    let top = blocks.iter().fold(f32x8::ZERO, |p, b| p.fast_max(f32x8::from(*b).abs()));
    rest.iter().map(|s| s.abs()).chain(top.to_array()).fold(0.0, f32::max)
}

/// Samples up to and including the last one above `floor`.
pub fn length_above(samples: &[f32], floor: f32) -> usize {
    let mut end = samples.len();
    while end >= 8 {
        let block: [f32; 8] = samples[end - 8..end].try_into().unwrap_or_default();
        if peak(&block) > floor {
            break;
        }
        end -= 8;
    }
    samples[..end].iter().rposition(|s| s.abs() > floor).map_or(0, |i| i + 1)
}

pub fn scale(y: &mut [f32], a: f32) {
    let (blocks, rest) = y.as_chunks_mut::<8>();
    let gain = f32x8::splat(a);
    for b in blocks {
        *b = (f32x8::from(*b) * gain).to_array();
    }
    rest.iter_mut().for_each(|v| *v *= a);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn same_as_scalar() {
        let x: Vec<f32> = (0..1003).map(|i| ((i * 7919) % 211) as f32 / 211.0 - 0.6).collect();
        assert_eq!(peak(&x), x.iter().fold(0.0, |p: f32, v| p.max(v.abs())));
        let mut y = x.clone();
        scale(&mut y, 2.0);
        assert!(y.iter().zip(&x).all(|(y, x)| *y == x * 2.0));
        for n in [0, 1, 7, 8, 9, 500] {
            let mut z = vec![0.0; 777];
            if n > 0 {
                z[n - 1] = -0.5;
            }
            assert_eq!(length_above(&z, 0.1), n);
        }
    }
}
