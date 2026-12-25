//! R4 graph geometry core: the pure plot math of
//! `js/graph-rendering.js` (`freqGrid` generation, `xOfF`/`xOfI`/`yOfDb`
//! with pad {top:28,right:20,bottom:36,left:54}) and the ±2.5 dB target
//! bounds band. This is the foundation for the Rust worker renderer;
//! pixel rasterization stays JS-side until that port lands. Oracle:
//! `tests/r2-oracle.mjs` Part 4.

pub const PAD_TOP: f64 = 28.0;
pub const PAD_RIGHT: f64 = 20.0;
pub const PAD_BOTTOM: f64 = 36.0;
pub const PAD_LEFT: f64 = 54.0;

/// JS: freqGrid[i] = 20 * 1000^(i/(n-1)). n<=1 -> NaN (0/0 in JS).
pub fn freq_at(i: usize, n: usize) -> f64 {
    if n <= 1 {
        return f64::NAN;
    }
    20.0 * 1000f64.powf(i as f64 / (n - 1) as f64)
}

pub fn plot_w(width: f64) -> f64 {
    (width - PAD_LEFT - PAD_RIGHT).max(50.0)
}

pub fn plot_h(height: f64) -> f64 {
    (height - PAD_TOP - PAD_BOTTOM).max(50.0)
}

/// JS xOfF(f) with logMin/logMax = log10(fMin/fMax).
pub fn x_of_f(f: f64, f_min: f64, f_max: f64, width: f64) -> f64 {
    let log_min = f_min.log10();
    let log_max = f_max.log10();
    PAD_LEFT + ((f.log10() - log_min) / (log_max - log_min)) * plot_w(width)
}

/// JS xOfI(i) given the precomputed log10(freqGrid[i]).
pub fn x_of_log10(log_f: f64, f_min: f64, f_max: f64, width: f64) -> f64 {
    let log_min = f_min.log10();
    let log_max = f_max.log10();
    PAD_LEFT + ((log_f - log_min) / (log_max - log_min)) * plot_w(width)
}

/// JS yOfDb(db).
pub fn y_of_db(db: f64, y_min: f64, y_max: f64, height: f64) -> f64 {
    PAD_TOP + ((y_max - db) / (y_max - y_min)) * plot_h(height)
}

/// Bounds band tops (target + bounds_db) and bottoms (target - bounds_db)
/// in plot coordinates, tops first then bottoms (each n long).
pub fn bounds_band(
    target: &[f64],
    bounds_db: f64,
    y_min: f64,
    y_max: f64,
    height: f64,
    out: &mut [f64],
) {
    let n = target.len().min(out.len() / 2);
    for i in 0..n {
        out[i] = y_of_db(target[i] + bounds_db, y_min, y_max, height);
        out[n + i] = y_of_db(target[i] - bounds_db, y_min, y_max, height);
    }
}

#[no_mangle]
pub extern "C" fn graph_freq_at(i: i32, n: i32) -> f64 {
    freq_at(super::n32(i), super::n32(n))
}

#[no_mangle]
pub extern "C" fn graph_x_of_f(f: f64, f_min: f64, f_max: f64, width: f64) -> f64 {
    x_of_f(f, f_min, f_max, width)
}

#[no_mangle]
pub extern "C" fn graph_y_of_db(db: f64, y_min: f64, y_max: f64, height: f64) -> f64 {
    y_of_db(db, y_min, y_max, height)
}

#[no_mangle]
pub extern "C" fn graph_bounds_band(
    target_ptr: usize,
    n_in: i32,
    bounds_db: f64,
    y_min: f64,
    y_max: f64,
    height: f64,
    out_ptr: usize,
) -> i32 {
    let n = super::n32(n_in);
    if target_ptr == 0 || out_ptr == 0 || n == 0 {
        return 0;
    }
    let target = unsafe { super::sl_f64_c(target_ptr, n) };
    let owned: Vec<f64> = target.to_vec();
    let out = super::sl_f64(out_ptr, 2 * n);
    bounds_band(&owned, bounds_db, y_min, y_max, height, out);
    1
}

// ---------------------------------------------------------------------------
// Interaction math ported from js/graph-interaction.js (zoom buttons,
// reset view, drag pan with log-range clamps, inverse axis mapping,
// nearest-handle hit test at 13px). Oracle: tests/r2-oracle.mjs Part 5.
// ---------------------------------------------------------------------------

/// zoomInBtn: span scaled to 0.76x around mid, min half-span 2.
pub fn zoom_in_y(y_min: f64, y_max: f64) -> (f64, f64) {
    let y_mid = 0.5 * (y_min + y_max);
    let y_half = ((y_max - y_min) * 0.38).max(2.0);
    (y_mid - y_half, y_mid + y_half)
}

/// zoomOutBtn: span scaled to 1.3x around mid, max half-span 60.
pub fn zoom_out_y(y_min: f64, y_max: f64) -> (f64, f64) {
    let y_mid = 0.5 * (y_min + y_max);
    let y_half = ((y_max - y_min) * 0.65).min(60.0);
    (y_mid - y_half, y_mid + y_half)
}

/// resetGraphView constants: [yMin, yMax, fMin, fMax].
pub fn reset_view() -> [f64; 4] {
    [-30.0, 30.0, 20.0, 20000.0]
}

/// Drag-pan (processCanvasPointerMove isDraggingCanvas branch): shifts
/// the log-freq range by -(dx/plotW)*logSpan clamped to [20, 20000]
/// preserving span, and the dB range by (dy/plotH)*ySpan (unclamped).
/// Inputs are the drag-start ranges; returns (fMin, fMax, yMin, yMax).
#[allow(clippy::too_many_arguments)]
pub fn pan_view(
    start_f_min: f64,
    start_f_max: f64,
    start_y_min: f64,
    start_y_max: f64,
    dx: f64,
    dy: f64,
    plot_w: f64,
    plot_h: f64,
) -> (f64, f64, f64, f64) {
    let log_span = start_f_max.log10() - start_f_min.log10();
    let d_log = -(dx / plot_w) * log_span;
    let mut n_log_min = start_f_min.log10() + d_log;
    let mut n_log_max = start_f_max.log10() + d_log;
    if n_log_min < 20f64.log10() {
        n_log_min = 20f64.log10();
        n_log_max = n_log_min + log_span;
    }
    if n_log_max > 20000f64.log10() {
        n_log_max = 20000f64.log10();
        n_log_min = n_log_max - log_span;
    }
    let d_db = (dy / plot_h) * (start_y_max - start_y_min);
    (
        10f64.powf(n_log_min),
        10f64.powf(n_log_max),
        start_y_min + d_db,
        start_y_max + d_db,
    )
}

/// Inverse of x_of_f.
pub fn x_to_freq(x: f64, f_min: f64, f_max: f64, width: f64) -> f64 {
    let log_min = f_min.log10();
    let log_max = f_max.log10();
    10f64.powf(log_min + ((x - PAD_LEFT) / plot_w(width)) * (log_max - log_min))
}

/// Inverse of y_of_db.
pub fn y_to_db(y: f64, y_min: f64, y_max: f64, height: f64) -> f64 {
    y_max - ((y - PAD_TOP) / plot_h(height)) * (y_max - y_min)
}

/// hitTestMainCorrectionsHandle core: nearest point strictly within
/// 13px (bestDist starts at 13.0, strict <). points: [x0,y0,x1,y1,...].
pub fn nearest_handle(mx: f64, my: f64, points: &[[f64; 2]]) -> i32 {
    let mut best: i32 = -1;
    let mut best_dist = 13.0f64;
    for (i, p) in points.iter().enumerate() {
        let d = ((mx - p[0]) * (mx - p[0]) + (my - p[1]) * (my - p[1])).sqrt();
        if d < best_dist {
            best_dist = d;
            best = i as i32;
        }
    }
    best
}

#[no_mangle]
pub extern "C" fn graph_zoom_y(y_min: f64, y_max: f64, zoom_in: i32, out_ptr: usize) -> i32 {
    if out_ptr == 0 {
        return 0;
    }
    let (a, b) = if zoom_in != 0 {
        zoom_in_y(y_min, y_max)
    } else {
        zoom_out_y(y_min, y_max)
    };
    let out = unsafe { core::slice::from_raw_parts_mut(out_ptr as *mut f64, 2) };
    out[0] = a;
    out[1] = b;
    1
}

#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub extern "C" fn graph_pan_view(
    f_min: f64,
    f_max: f64,
    y_min: f64,
    y_max: f64,
    dx: f64,
    dy: f64,
    plot_w: f64,
    plot_h: f64,
    out_ptr: usize,
) -> i32 {
    if out_ptr == 0 {
        return 0;
    }
    let (a, b, c, d) = pan_view(f_min, f_max, y_min, y_max, dx, dy, plot_w, plot_h);
    let out = unsafe { core::slice::from_raw_parts_mut(out_ptr as *mut f64, 4) };
    out[0] = a;
    out[1] = b;
    out[2] = c;
    out[3] = d;
    1
}

#[no_mangle]
pub extern "C" fn graph_x_to_freq(x: f64, f_min: f64, f_max: f64, width: f64) -> f64 {
    x_to_freq(x, f_min, f_max, width)
}

#[no_mangle]
pub extern "C" fn graph_y_to_db(y: f64, y_min: f64, y_max: f64, height: f64) -> f64 {
    y_to_db(y, y_min, y_max, height)
}

#[no_mangle]
pub extern "C" fn graph_nearest_handle(mx: f64, my: f64, pts_ptr: usize, n_in: i32) -> i32 {
    let n = super::n32(n_in);
    if pts_ptr == 0 || n == 0 {
        return -1;
    }
    let flat = unsafe { super::sl_f64_c(pts_ptr, 2 * n) };
    let points: Vec<[f64; 2]> = flat.chunks_exact(2).map(|c| [c[0], c[1]]).collect();
    nearest_handle(mx, my, &points)
}

/// Live-FFT grid mapping (js/audio-engine.js meter loop): linear
/// interpolation of analyser bins onto the log freq grid.
/// bins: f32[n_bins], freqs: f64[n], out: f64[n].
pub fn fft_map(bins: &[f32], freqs: &[f64], bin_hz: f64, out: &mut [f64]) {
    let n_bins = bins.len();
    if n_bins == 0 {
        out.fill(-120.0);
        return;
    }
    for i in 0..out.len().min(freqs.len()) {
        let exact = freqs[i] / bin_hz;
        let b0 = (exact.floor() as i64).clamp(0, n_bins as i64 - 1) as usize;
        let b1 = (b0 + 1).min(n_bins - 1);
        let frac = exact - b0 as f64;
        let val = bins[b0] as f64 * (1.0 - frac) + bins[b1] as f64 * frac;
        out[i] = if val.is_finite() { val } else { -120.0 };
    }
}

#[no_mangle]
pub extern "C" fn graph_fft_map(
    bins_ptr: usize,
    n_bins_in: i32,
    freq_ptr: usize,
    n_in: i32,
    bin_hz: f64,
    out_ptr: usize,
) -> i32 {
    let n_bins = super::n32(n_bins_in);
    let n = super::n32(n_in);
    if bins_ptr == 0 || freq_ptr == 0 || out_ptr == 0 || n_bins == 0 || n == 0 {
        return 0;
    }
    let bins: &[f32] = unsafe { core::slice::from_raw_parts(bins_ptr as *const f32, n_bins) };
    let freqs: &[f64] = unsafe { super::sl_f64_c(freq_ptr, n) };
    let bins_owned: Vec<f32> = bins.to_vec();
    let freqs_owned: Vec<f64> = freqs.to_vec();
    let out = super::sl_f64(out_ptr, n);
    fft_map(&bins_owned, &freqs_owned, bin_hz, out);
    1
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn freq_grid_endpoints() {
        assert_eq!(freq_at(0, 1024), 20.0);
        assert!((freq_at(1023, 1024) - 20000.0).abs() < 1e-9);
        assert!(freq_at(0, 1).is_nan());
    }

    #[test]
    fn axis_mapping() {
        let x0 = x_of_f(20.0, 20.0, 20000.0, 900.0);
        assert_eq!(x0, PAD_LEFT);
        let x1 = x_of_f(20000.0, 20.0, 20000.0, 900.0);
        assert!((x1 - (900.0 - PAD_RIGHT)).abs() < 1e-9);
        assert_eq!(y_of_db(15.0, -15.0, 15.0, 420.0), PAD_TOP);
        assert!((y_of_db(-15.0, -15.0, 15.0, 420.0) - (420.0 - PAD_BOTTOM)).abs() < 1e-9);
        // Small canvases clamp plot size to 50 (JS Math.max).
        assert_eq!(plot_w(60.0), 50.0);
        assert_eq!(plot_h(60.0), 50.0);
    }

    #[test]
    fn interaction_math() {
        assert_eq!(zoom_in_y(-30.0, 30.0), (-22.8, 22.8));
        assert_eq!(zoom_out_y(-30.0, 30.0), (-39.0, 39.0));
        assert_eq!(zoom_out_y(-30.0, 30.0).1, 39.0);
        // Pan clamps at the 20 Hz edge preserving span.
        let (fmin, fmax, _, _) = pan_view(20.0, 20000.0, -30.0, 30.0, 500.0, 0.0, 800.0, 356.0);
        assert!((fmin - 20.0).abs() < 1e-9 && (fmax - 20000.0).abs() < 1e-6);
        // Inverse mappings round-trip.
        let x = x_of_f(1000.0, 20.0, 20000.0, 900.0);
        assert!((x_to_freq(x, 20.0, 20000.0, 900.0) - 1000.0).abs() < 1e-6);
        let y = y_of_db(3.0, -15.0, 15.0, 420.0);
        assert!((y_to_db(y, -15.0, 15.0, 420.0) - 3.0).abs() < 1e-9);
        assert_eq!(nearest_handle(100.0, 100.0, &[[105.0, 100.0], [200.0, 200.0]]), 0);
        assert_eq!(nearest_handle(100.0, 100.0, &[[113.0, 100.0]]), -1); // strict < 13
        assert_eq!(reset_view(), [-30.0, 30.0, 20.0, 20000.0]);
    }

    #[test]
    fn fft_map_matches_js_formula() {
        // binHz = 48000/8192; bins ramp 0..4095 scaled.
        let bins: Vec<f32> = (0..4096).map(|i| i as f32 * 0.01 - 20.0).collect();
        let bin_hz = 48000.0 / 8192.0;
        let freqs: Vec<f64> = (0..1024).map(|i| freq_at(i, 1024)).collect();
        let mut out = vec![0.0; 1024];
        fft_map(&bins, &freqs, bin_hz, &mut out);
        for i in 0..1024 {
            let exact = freqs[i] / bin_hz;
            let b0 = (exact.floor() as i64).clamp(0, 4095) as usize;
            let b1 = (b0 + 1).min(4095);
            let frac = exact - b0 as f64;
            let want = bins[b0] as f64 * (1.0 - frac) + bins[b1] as f64 * frac;
            let want = if want.is_finite() { want } else { -120.0 };
            assert!((out[i] - want).abs() < 1e-12, "i={i} {} vs {want}", out[i]);
        }
        // Non-finite bins -> -120.
        let mut bad = vec![f32::NAN; 16];
        bad[3] = f32::INFINITY;
        let mut o2 = vec![0.0; 4];
        fft_map(&bad, &[20.0, 100.0, 1000.0, 20000.0], 100.0, &mut o2);
        assert!(o2.iter().all(|v| *v == -120.0), "{o2:?}");
    }
}
