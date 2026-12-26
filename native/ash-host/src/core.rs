//! Typed bindings to an ash-core instance (`native/ash-core`, raw extern "C")
//! and scratch allocations in its linear memory. Pointers are byte offsets.

use std::ops::Deref;
use std::rc::Rc;

use js_sys::{Float32Array, Float64Array, Int32Array, Uint8Array, WebAssembly};
use wasm_bindgen::prelude::*;

use crate::js;

#[wasm_bindgen]
extern "C" {
    /// The export object of an ash-core instance.
    pub type AshExports;

    #[wasm_bindgen(method, getter)]
    pub fn memory(this: &AshExports) -> WebAssembly::Memory;

    #[wasm_bindgen(method, catch)]
    pub fn abi_version(this: &AshExports) -> Result<u32, JsValue>;
    #[wasm_bindgen(method, catch)]
    pub fn init(this: &AshExports) -> Result<(), JsValue>;
    #[wasm_bindgen(method, catch)]
    pub fn alloc_bytes(this: &AshExports, n: u32) -> Result<u32, JsValue>;
    #[wasm_bindgen(method, catch)]
    pub fn free_bytes(this: &AshExports, ptr: u32, n: u32) -> Result<(), JsValue>;

    // Filter design and DSP.
    #[wasm_bindgen(method, catch)]
    pub fn butterworth_sos(this: &AshExports, cutoff: f64, fs: f64, order: i32, hp: i32, out: u32) -> Result<i32, JsValue>;
    #[wasm_bindgen(method, catch)]
    pub fn kaiser_lowpass(this: &AshExports, n: u32, cutoff: f64, beta: f64, out: u32) -> Result<i32, JsValue>;
    #[wasm_bindgen(method, catch)]
    pub fn fade_delay_inplace(this: &AshExports, ch: u32, n: u32, fade: u32, fade_len: u32, delay: i32) -> Result<i32, JsValue>;
    #[wasm_bindgen(method, catch)]
    pub fn convolve_f32(this: &AshExports, a: u32, a_len: u32, b: u32, b_len: u32, out: u32, out_len: u32) -> Result<(), JsValue>;
    #[wasm_bindgen(method, catch)]
    pub fn smooth_gaussian_octave(this: &AshExports, data: u32, n: u32, fraction: f64, out: u32) -> Result<(), JsValue>;
    #[wasm_bindgen(method, catch)]
    pub fn min_phase_db(this: &AshExports, db: u32, fraction: f64, len: u32, out: u32) -> Result<(), JsValue>;
    #[wasm_bindgen(method, catch)]
    pub fn build_parametric_eq(this: &AshExports, data: u32, n: u32, low_hz: f64, high_hz: f64, out: u32, out_len: u32) -> Result<f64, JsValue>;
    #[wasm_bindgen(method, catch)]
    pub fn bs1770_coeffs(this: &AshExports, fs: f64, out: u32) -> Result<(), JsValue>;
    #[wasm_bindgen(method, catch)]
    pub fn lufs(this: &AshExports, c0: u32, c1: u32, len: u32, fs: i32, coeffs: u32) -> Result<f64, JsValue>;

    // HRIR grid.
    #[wasm_bindgen(method, catch)]
    pub fn nearest_grid(this: &AshExports, pos: u32, n: u32, fix_kind: i32, fix_az: f32, fix_el: f32, out: u32) -> Result<(), JsValue>;
    #[wasm_bindgen(method, catch)]
    pub fn pairs_load(this: &AshExports, ir: u32, ir_elems: u32, n_recv: u32, ir_len: u32, keep: u32, lp: u32, lp_nsec: u32, taps: u32, n_taps: u32, up: u32, down: u32, half: u32) -> Result<u32, JsValue>;
    #[wasm_bindgen(method, catch)]
    pub fn pairs_db_sum(this: &AshExports, weight: u32, n: u32, out: u32) -> Result<(), JsValue>;
    #[wasm_bindgen(method, catch)]
    pub fn pairs_finish(this: &AshExports, fir: u32, fir_len: u32, sos: u32, nsec: u32, zero_phase: i32) -> Result<u32, JsValue>;
    #[wasm_bindgen(method, catch)]
    pub fn grid_eq(this: &AshExports, avg: u32, adj: u32, fir: u32, curves: u32) -> Result<(), JsValue>;
    #[wasm_bindgen(method, catch)]
    pub fn align_pairs(this: &AshExports, ir: u32, n: u32, n_recv: u32, ir_len: u32, keep: u32, lp: u32, lp_nsec: u32, out: u32) -> Result<(), JsValue>;
    #[wasm_bindgen(method, catch)]
    pub fn filter_pairs(this: &AshExports, src: u32, n: u32, sos: u32, nsec: u32, fb: i32, out: u32, stats: u32) -> Result<(), JsValue>;
    #[wasm_bindgen(method, catch)]
    pub fn set_ctf_ref(this: &AshExports, ptr: u32, len: u32, nch: u32, nsamp: u32) -> Result<(), JsValue>;
    #[wasm_bindgen(method, catch)]
    pub fn ctf_db_sum_dirs(this: &AshExports, dirs: u32, n: u32, out: u32) -> Result<(), JsValue>;

    // Room.
    #[wasm_bindgen(method, catch)]
    pub fn room_pair(this: &AshExports, pair: u32, nfft: u32, len: u32, fade: u32, fade_len: u32, fade_start: u32, delay: i32, sos: u32, nsec: u32, fb: i32, spec: u32, sample: u32, out: u32) -> Result<(), JsValue>;

    // Engine (main instance).
    #[wasm_bindgen(method, catch)]
    pub fn engine_grid_ptr(this: &AshExports) -> Result<u32, JsValue>;
    #[wasm_bindgen(method, catch)]
    pub fn engine_cells_alloc(this: &AshExports, sos: u32, nsec: u32, fb: i32) -> Result<u32, JsValue>;
    #[wasm_bindgen(method, catch)]
    pub fn engine_stats_ptr(this: &AshExports) -> Result<u32, JsValue>;
    #[wasm_bindgen(method, catch)]
    pub fn engine_cells_ready(this: &AshExports) -> Result<(), JsValue>;
    #[wasm_bindgen(method, catch)]
    pub fn engine_modes(this: &AshExports, out: u32) -> Result<u32, JsValue>;
    #[wasm_bindgen(method, catch)]
    pub fn engine_room_ptr(this: &AshExports, groups: u32, nfft: u32, group: u32, gain: f64) -> Result<u32, JsValue>;
    #[wasm_bindgen(method, catch)]
    pub fn engine_room_alloc(this: &AshExports, groups: u32, nfft: u32, group: u32) -> Result<u32, JsValue>;
    #[wasm_bindgen(method, catch)]
    pub fn engine_room_gain(this: &AshExports, gain: f64) -> Result<(), JsValue>;
    #[wasm_bindgen(method, catch)]
    pub fn engine_sample_ptr(this: &AshExports) -> Result<u32, JsValue>;
    #[wasm_bindgen(method, catch)]
    pub fn engine_prepare(this: &AshExports, gain: f64, mirror: i32, sub: u32, fade: u32, sos: u32, n_align: u32, n_lp: u32, n_hp: u32, fb: i32, fc: f64, crop_db: f64, elevs: u32, out: u32, defer_base: i32) -> Result<(), JsValue>;
    #[wasm_bindgen(method, catch)]
    pub fn engine_finish_base(this: &AshExports, level: f64, crop_db: f64) -> Result<u32, JsValue>;
    #[wasm_bindgen(method, catch)]
    pub fn engine_filter_cells(this: &AshExports, elevs: u32) -> Result<(), JsValue>;
    #[wasm_bindgen(method, catch)]
    pub fn engine_cell_matrix(this: &AshExports, out: u32) -> Result<(), JsValue>;
    #[wasm_bindgen(method, catch)]
    pub fn engine_sub_revision(this: &AshExports) -> Result<u32, JsValue>;
    #[wasm_bindgen(method, catch)]
    pub fn room_filter(this: &AshExports, pair: u32, nfft: u32, sos: u32, nsec: u32, fb: i32, spec: u32) -> Result<(), JsValue>;
    #[wasm_bindgen(method, catch)]
    pub fn engine_ptr(this: &AshExports, what: i32) -> Result<u32, JsValue>;
    #[wasm_bindgen(method, catch)]
    pub fn engine_len(this: &AshExports, what: i32) -> Result<u32, JsValue>;
    #[wasm_bindgen(method, catch)]
    pub fn engine_scale(this: &AshExports) -> Result<f64, JsValue>;
    #[wasm_bindgen(method, catch)]
    pub fn df_sum(this: &AshExports, cells: u32, cells_len: u32, gain: f32, channel: u32, n_cells: u32, bases: u32, n_bases: u32, sos: u32, nsec: u32, fb: i32, out: u32) -> Result<(), JsValue>;
    #[wasm_bindgen(method, catch)]
    pub fn engine_render_input(this: &AshExports, elev: i32, az: i32, ear: i32, crop: u32) -> Result<i32, JsValue>;
    #[wasm_bindgen(method, catch)]
    pub fn engine_render(this: &AshExports, dirs: u32, n_dirs: u32, crop: u32, legacy: u32, legacy_elems: u32) -> Result<f32, JsValue>;
    #[wasm_bindgen(method, catch)]
    pub fn engine_peak(this: &AshExports, dirs: u32, n_dirs: u32, crop: u32, legacy: u32, legacy_elems: u32, floor: f32) -> Result<f32, JsValue>;
    #[wasm_bindgen(method, catch)]
    pub fn engine_out_ptr(this: &AshExports) -> Result<u32, JsValue>;

    // EQ design.
    #[wasm_bindgen(method, catch)]
    pub fn eq_design(this: &AshExports, avg: u32, params: u32, adj: u32, ctf: u32, fir: u32, fir_len: u32, inv: u32) -> Result<i32, JsValue>;
    #[wasm_bindgen(method, catch)]
    pub fn eq_finish(this: &AshExports, base: u32, base_len: u32, fir: u32, fir_len: u32) -> Result<i32, JsValue>;
    #[wasm_bindgen(method, catch)]
    pub fn eq_ptr(this: &AshExports) -> Result<u32, JsValue>;
    #[wasm_bindgen(method, catch)]
    pub fn eq_len(this: &AshExports) -> Result<u32, JsValue>;
}

/// The ash-core ABI this host drives.
pub const ABI: u32 = 2;

#[derive(Clone)]
pub struct Core(Rc<AshExports>);

impl Deref for Core {
    type Target = AshExports;
    fn deref(&self) -> &AshExports {
        &self.0
    }
}

impl Core {
    pub fn new(exports: JsValue) -> Result<Core, JsValue> {
        let ex: AshExports = exports.unchecked_into();
        if ex.abi_version().ok() != Some(ABI) {
            return Err(js::error("ash-core ABI mismatch"));
        }
        Ok(Core(Rc::new(ex)))
    }

    pub fn exports(&self) -> &JsValue {
        (*self.0).as_ref()
    }

    /// The current memory buffer: take views right before using them, any
    /// call into the core may grow the memory.
    pub fn buffer(&self) -> JsValue {
        self.memory().buffer()
    }

    pub fn f32(&self, ptr: u32, len: u32) -> Float32Array {
        Float32Array::new_with_byte_offset_and_length(&self.buffer(), ptr, len)
    }

    pub fn f64(&self, ptr: u32, len: u32) -> Float64Array {
        Float64Array::new_with_byte_offset_and_length(&self.buffer(), ptr, len)
    }

    pub fn i32(&self, ptr: u32, len: u32) -> Int32Array {
        Int32Array::new_with_byte_offset_and_length(&self.buffer(), ptr, len)
    }

    pub fn u8(&self, ptr: u32, len: u32) -> Uint8Array {
        Uint8Array::new_with_byte_offset_and_length(&self.buffer(), ptr, len)
    }

    pub fn scratch(&self) -> Scratch {
        Scratch { core: self.clone(), held: Vec::new() }
    }

    /// Butterworth second-order sections, five coefficients each.
    pub fn butterworth(&self, cutoff: f64, fs: f64, order: i32, high: bool) -> Result<Vec<f64>, JsValue> {
        let sections = (order.max(1) as u32).div_ceil(2) + 1;
        let mut s = self.scratch();
        let ptr = s.alloc(sections * 40)?;
        let n = self.butterworth_sos(cutoff, fs, order, high as i32, ptr)?;
        if n <= 0 {
            return Err(js::error("ash-core unavailable (Butterworth design)"));
        }
        Ok(self.f64(ptr, n as u32 * 5).to_vec())
    }
}

/// Allocations in the core's memory, freed on drop.
pub struct Scratch {
    core: Core,
    held: Vec<(u32, u32)>,
}

impl Scratch {
    pub fn alloc(&mut self, bytes: u32) -> Result<u32, JsValue> {
        let ptr = self.core.alloc_bytes(bytes)?;
        self.held.push((ptr, bytes));
        Ok(ptr)
    }

    pub fn f32(&mut self, v: &[f32]) -> Result<u32, JsValue> {
        let ptr = self.alloc(v.len() as u32 * 4)?;
        self.core.f32(ptr, v.len() as u32).copy_from(v);
        Ok(ptr)
    }

    pub fn f64(&mut self, v: &[f64]) -> Result<u32, JsValue> {
        let ptr = self.alloc(v.len() as u32 * 8)?;
        self.core.f64(ptr, v.len() as u32).copy_from(v);
        Ok(ptr)
    }

    pub fn i32(&mut self, v: &[i32]) -> Result<u32, JsValue> {
        let ptr = self.alloc(v.len() as u32 * 4)?;
        self.core.i32(ptr, v.len() as u32).copy_from(v);
        Ok(ptr)
    }

    pub fn u8(&mut self, v: &[u8]) -> Result<u32, JsValue> {
        let ptr = self.alloc(v.len() as u32)?;
        self.core.u8(ptr, v.len() as u32).copy_from(v);
        Ok(ptr)
    }

    /// A JS typed array or array, stored as f32.
    pub fn js_f32(&mut self, src: &JsValue) -> Result<(u32, u32), JsValue> {
        let n = js::len(src);
        let ptr = self.alloc(n * 4)?;
        self.core.f32(ptr, n).set(src, 0);
        Ok((ptr, n))
    }

    /// A JS typed array or array, stored as f64.
    pub fn js_f64(&mut self, src: &JsValue) -> Result<(u32, u32), JsValue> {
        let n = js::len(src);
        let ptr = self.alloc(n * 8)?;
        self.core.f64(ptr, n).set(src, 0);
        Ok((ptr, n))
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        for &(ptr, bytes) in &self.held {
            let _ = self.core.free_bytes(ptr, bytes);
        }
    }
}
