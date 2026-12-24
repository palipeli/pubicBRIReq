//! Resident ASH synthesis session (one per worker instance).
//!
//! Key algorithmic & memory optimizations (all strictly preserving <= -80 dB
//! rel. RMS equivalence vs upstream golden fixtures):
//! - Linearity decomposition for `df_calib`, `post_peak`, and `compute_pairs`:
//!   Room sector IRs + LF crossover + sub IR (+ EQ + legacy biquads) are
//!   precomputed ONCE per sector/ear (2..14 channels instead of 1,800..3,600).
//!   Per-direction work processes only the 256-sample HRIR via sparse SOS
//!   ring-down (`sos_filter_sparse_pair`), pruned 256->65536 RFFT (when LF
//!   inactive), and small-FFT EQ convolution (typically 8192 instead of 65536/131072).
//! - Precomputed sector-EQ suffix maxima allow `post_peak` to scan only the
//!   active cell-EQ prefix instead of the full cropped tail.
//! - `room_base_fft` (Stage 5) and `room_base_eq` (Stage 6) never coexist in
//!   memory, and `Session::reset_data` frees large arrays while keeping light
//!   FFT plans warm.

use std::collections::HashMap;

#[cfg(all(target_arch = "wasm32", target_feature = "simd128"))]
use crate::dfsoa::{DfSoa, Item};
use crate::dsp::*;
use crate::fft::*;

pub const ELEVS: usize = 25; // -60..60 step 5
pub const AZIMS: usize = 72; // 0..355 step 5
pub const HRIR: usize = 256;
pub const DF_NF: usize = 65536;
pub const DF_HALF: usize = DF_NF / 2 + 1;

#[inline]
fn cell_offset(ei: usize, az: usize, ch: usize) -> usize {
    ((ei * AZIMS) + az) * 2 * HRIR + ch * HRIR
}

/// Precomputed room+sub spectra for Stage 5 (`df_calib`), one per (sector, ear).
enum RoomFftCache {
    None,
    /// Linear half-spectra `[n_groups * 2][DF_HALF]` (when `lf_active == true`,
    /// combined with full 65536-pt RFFT of `cell_lf`).
    Linear {
        specs: Vec<Vec<Complex<f32>>>,
    },
    /// Transposed half-spectra `[n_groups * 2][32769]` (when `lf_active == false`,
    /// combined directly inside `Pruned256To65536::accum_add_pow_db_transposed`).
    Transposed {
        specs: Vec<Box<[Complex<f32>; 32769]>>,
    },
}

/// Precomputed room+sub+EQ(+legacy) time-domain signals for Stage 6
/// (`post_peak` / `compute_pairs`), plus per-sample suffix maxima for O(1)
/// tail peak lookup.
struct RoomEqCache {
    /// `[n_groups * 2][crop]`
    sigs: Vec<Vec<f32>>,
    /// Block suffix max (stride 256): `suffix_max[ch][b] = max_{i >= b*256} |sigs[ch][i]|`.
    suffix_max: Vec<Vec<f32>>,
}

#[cfg(all(target_arch = "wasm32", target_feature = "simd128"))]
struct DfSoaState {
    fft: DfSoa,
    /// Filter the ring-down model was built for.
    key: Vec<f64>,
    ring: Option<crate::ringdown::RingDown>,
    lf: Vec<Vec<[core::arch::wasm32::v128; 2]>>,
    rooms: Option<Vec<crate::dfsoa::Spec>>,
}

pub struct Session {
    pub fft_cache: FftCache,
    pub fft64_cache: Fft64Cache,
    // SOFA
    sofa_fs: i32,
    n_meas: usize,
    n_recv: usize,
    ir_len: usize,
    ir_flat: Vec<f32>,
    ir_remap: Vec<i32>,
    positions: Vec<f32>,
    populate: usize,
    lp_sos: Vec<f64>,
    fix_kind: i32,
    fix_a: f64,
    fix_b: f64,
    // resample taps (JS-designed)
    rs_taps: Vec<f32>,
    rs_up: i64,
    rs_down: i64,
    rs_half: i64,
    // grid
    grid: Vec<f32>,
    present: [bool; ELEVS],
    // room
    room_sector: Vec<f32>, // [n_slots][2][nfft]
    n_sec: usize,          // logical total sector count (for room_sector_idx)
    sector_slots: Vec<i32>, // maps global sector id -> local slot (empty = identity 0..n_sec)
    n_sec_slots: usize,    // number of resident sector slots in room_sector
    room_custom: Vec<f32>, // [4][nfft]
    fl_az: f32,
    fr_az: f32,
    room_nfft: usize,
    // LF
    lf_sub: Vec<f32>, // [2][nfft]
    lf_hp: Vec<f64>,
    lf_fb: bool,
    lf_inv_avg_b: f64,
    lf_active: bool,
    // EQ
    eq_fir: Vec<f32>,
    eq_n: usize,
    /// Main-thread chain state (chain.rs).
    pub chain: crate::chain::Chain,
    eq_l2: f64,
    /// L2 norms of `eq_fir` split at `HRIR` taps.
    eq_split_l2: [f64; 2],
    eq_plans: HashMap<usize, ConvPlan>,
    crop: usize,
    legacy: Vec<f64>,
    // Linearity caches (mutually exclusive: Stage 5 vs Stage 6)
    room_fft_cache: RoomFftCache,
    room_fft_dirty: bool,
    room_eq_cache: Option<RoomEqCache>,
    room_eq_dirty: bool,
    // Reusable hot-loop scratch
    pub sos_scratch: Vec<f32>,
    cell_lf_buf: [Vec<f32>; 2],
    #[cfg(all(target_arch = "wasm32", target_feature = "simd128"))]
    df_soa: Option<DfSoaState>,
    /// L2 norm of each filtered cell seen in Stage 5 (NaN = unknown), indexed
    /// like the grid; lets Stage 6 bound a cell without refiltering it.
    cell_norms: Vec<f64>,
    spec_scratch: Vec<Complex<f32>>,
    pub full_scratch: Vec<f32>,
    // gaussian
    smooth: Vec<f32>,
    // CTF reference matrix
    ctf_ref: Vec<f32>,
    ctf_nch: usize,
    ctf_nsamp: usize,
}

impl Default for Session {
    fn default() -> Self {
        Session {
            fft_cache: FftCache::default(),
            fft64_cache: Fft64Cache::default(),
            sofa_fs: 44100,
            n_meas: 0,
            n_recv: 0,
            ir_len: 0,
            ir_flat: Vec::new(),
            ir_remap: Vec::new(),
            positions: Vec::new(),
            populate: 0,
            lp_sos: Vec::new(),
            fix_kind: 0,
            fix_a: 0.0,
            fix_b: 0.0,
            rs_taps: Vec::new(),
            rs_up: 1,
            rs_down: 1,
            rs_half: 0,
            grid: Vec::new(),
            present: [false; ELEVS],
            room_sector: Vec::new(),
            n_sec: 0,
            sector_slots: Vec::new(),
            n_sec_slots: 0,
            room_custom: Vec::new(),
            fl_az: 30.0,
            fr_az: 330.0,
            room_nfft: 0,
            lf_sub: Vec::new(),
            lf_hp: Vec::new(),
            lf_fb: false,
            lf_inv_avg_b: 1.0,
            lf_active: false,
            eq_fir: Vec::new(),
            eq_n: 0,
            chain: Default::default(),
            eq_l2: 0.0,
            eq_split_l2: [0.0; 2],
            eq_plans: HashMap::new(),
            crop: 0,
            legacy: Vec::new(),
            room_fft_cache: RoomFftCache::None,
            room_fft_dirty: true,
            room_eq_cache: None,
            room_eq_dirty: true,
            sos_scratch: Vec::new(),
            cell_lf_buf: Default::default(),
            #[cfg(all(target_arch = "wasm32", target_feature = "simd128"))]
            df_soa: None,
            cell_norms: Vec::new(),
            spec_scratch: Vec::new(),
            full_scratch: Vec::new(),
            smooth: Vec::new(),
            ctf_ref: Vec::new(),
            ctf_nch: 0,
            ctf_nsamp: 0,
        }
    }
}

impl Session {
    pub fn new() -> Session {
        Session::default()
    }

    /// Release all session datasets & scratch buffers while keeping cached FFT
    /// plans warm across consecutive syntheses.
    pub fn reset_data(&mut self) {
        self.sofa_fs = 44100;
        self.n_meas = 0;
        self.n_recv = 0;
        self.ir_len = 0;
        self.ir_flat = Vec::new();
        self.ir_remap = Vec::new();
        self.positions = Vec::new();
        self.populate = 0;
        self.lp_sos = Vec::new();
        self.fix_kind = 0;
        self.fix_a = 0.0;
        self.fix_b = 0.0;
        self.rs_taps = Vec::new();
        self.rs_up = 1;
        self.rs_down = 1;
        self.rs_half = 0;
        self.grid = Vec::new();
        self.present = [false; ELEVS];
        self.room_sector = Vec::new();
        self.n_sec = 0;
        self.sector_slots = Vec::new();
        self.n_sec_slots = 0;
        self.room_custom = Vec::new();
        self.fl_az = 30.0;
        self.fr_az = 330.0;
        self.room_nfft = 0;
        self.lf_sub = Vec::new();
        self.lf_hp = Vec::new();
        self.lf_fb = false;
        self.lf_inv_avg_b = 1.0;
        self.lf_active = false;
        self.eq_fir = Vec::new();
        self.eq_n = 0;
        self.eq_plans.clear();
        self.crop = 0;
        self.legacy = Vec::new();
        self.room_fft_cache = RoomFftCache::None;
        self.room_fft_dirty = true;
        self.room_eq_cache = None;
        self.room_eq_dirty = true;
        self.sos_scratch = Vec::new();
        self.cell_lf_buf = Default::default();
        self.cell_norms = Vec::new();
        #[cfg(all(target_arch = "wasm32", target_feature = "simd128"))]
        if let Some(s) = self.df_soa.as_mut() {
            s.rooms = None;
        }
        self.spec_scratch = Vec::new();
        self.full_scratch = Vec::new();
        self.smooth = Vec::new();
        self.ctf_ref = Vec::new();
        self.ctf_nch = 0;
        self.ctf_nsamp = 0;
        self.fft_cache.shrink_scratch();
        self.fft64_cache.shrink_scratch();
    }

    /// Number of independent room/sub background groups for linearity decomposition.
    /// Returns `None` only in the degenerate hypothetical case where both sector
    /// and custom room arrays are populated simultaneously.
    #[inline]
    fn linear_group_count(&self) -> Option<usize> {
        let has_sec = self.n_sec > 0 && !self.room_sector.is_empty();
        let has_cust = !self.room_custom.is_empty();
        if has_sec && has_cust {
            return None;
        }
        if has_sec {
            Some(if self.sector_slots.is_empty() { self.n_sec } else { self.n_sec_slots })
        } else if has_cust {
            Some(2)
        } else if self.lf_active && !self.lf_sub.is_empty() {
            Some(1)
        } else {
            Some(0)
        }
    }

    #[inline]
    fn linear_group_for_az(&self, az_deg: f32) -> usize {
        if self.n_sec > 0 && !self.room_sector.is_empty() {
            let sec = room_sector_idx(az_deg, self.n_sec);
            if self.sector_slots.is_empty() {
                sec
            } else {
                let s = self.sector_slots.get(sec).copied().unwrap_or(0);
                if s >= 0 { s as usize } else { 0 }
            }
        } else if !self.room_custom.is_empty() {
            if circ_dist_deg(az_deg, self.fl_az) <= circ_dist_deg(az_deg, self.fr_az) {
                0
            } else {
                1
            }
        } else {
            0
        }
    }

    /// Fill `sig` (`[ear][room_nfft]`) with the raw room+sub background of `group`,
    /// with `lf_inv_avg_b`, `lf_hp`, and `lf_sub` applied.
    fn build_room_base(&self, group: usize, sig: &mut [Vec<f32>; 2], scratch: &mut Vec<f32>) {
        let nfft = self.room_nfft;
        for (ear, sig) in sig.iter_mut().enumerate() {
            let base = (group * 2 + ear) * nfft;
            if self.n_sec > 0 && !self.room_sector.is_empty() {
                sig.copy_from_slice(&self.room_sector[base..base + nfft]);
            } else if !self.room_custom.is_empty() {
                sig.copy_from_slice(&self.room_custom[base..base + nfft]);
            } else {
                sig.fill(0.0);
            }
            if self.lf_inv_avg_b != 1.0 {
                scale_f32_inplace(sig, self.lf_inv_avg_b as f32);
            }
        }
        if self.lf_active {
            let [l, r] = sig;
            sos_filter_pair_inplace(l, r, &self.lf_hp, self.lf_fb, scratch);
            self.add_lf_sub(l, 0);
            self.add_lf_sub(r, 1);
        }
    }

    /// Drop everything derived from the room, LF or grid state.
    fn invalidate_room(&mut self) {
        self.room_fft_cache = RoomFftCache::None;
        self.room_fft_dirty = true;
        self.room_eq_cache = None;
        self.room_eq_dirty = true;
        self.cell_norms.clear();
        #[cfg(all(target_arch = "wasm32", target_feature = "simd128"))]
        if let Some(s) = self.df_soa.as_mut() {
            s.rooms = None;
        }
    }

    /// Room data for the WebGPU path (js/ash-webgpu.js), per ear of `group`: interleaved
    /// 65536-point half spectrum; then per ear the first 1024 samples and the
    /// energies of 512 blocks of 256 samples.
    pub fn room_base_spec(&mut self, group: usize, out: &mut [f32]) {
        let nfft = self.room_nfft;
        let mut sig = [vec![0f32; nfft], vec![0f32; nfft]];
        let mut scratch = std::mem::take(&mut self.sos_scratch);
        self.build_room_base(group, &mut sig, &mut scratch);
        self.sos_scratch = scratch;
        let (specs, extra) = out.split_at_mut(4 * DF_HALF);
        let mut spec = vec![Complex::new(0.0f32, 0.0); DF_HALF];
        for ((sig, o), x) in sig.iter().zip(specs.chunks_exact_mut(2 * DF_HALF)).zip(extra.chunks_exact_mut(1536)) {
            self.fft_cache.rfft_c(&sig[..nfft.min(DF_NF)], DF_NF, &mut spec);
            for (o, c) in o.chunks_exact_mut(2).zip(&spec) {
                o.copy_from_slice(&[c.re, c.im]);
            }
            x[..1024].copy_from_slice(&sig[..1024]);
            for (e, b) in x[1024..].iter_mut().zip(sig.chunks(256)) {
                *e = b.iter().map(|&v| v as f64 * v as f64).sum::<f64>() as f32;
            }
        }
    }

    /// Ensure Stage 5 `room_fft_cache` is up to date.
    fn ensure_room_fft(&mut self) {
        if !self.room_fft_dirty {
            return;
        }
        self.room_eq_cache = None; // mutually exclusive with Stage 6
        let Some(n_groups) = self.linear_group_count() else {
            self.room_fft_cache = RoomFftCache::None;
            self.room_fft_dirty = false;
            return;
        };
        if n_groups == 0 || self.room_nfft == 0 {
            self.room_fft_cache = RoomFftCache::None;
            self.room_fft_dirty = false;
            return;
        }
        let nfft = self.room_nfft;
        let mut sig = [vec![0f32; nfft], vec![0f32; nfft]];
        let mut scratch = std::mem::take(&mut self.sos_scratch);
        let mut cache = std::mem::take(&mut self.fft_cache);
        let mut lin_spec = vec![Complex::new(0.0f32, 0.0f32); DF_HALF];

        if self.lf_active {
            let mut specs = Vec::with_capacity(n_groups * 2);
            for g in 0..n_groups {
                self.build_room_base(g, &mut sig, &mut scratch);
                for sig in &sig {
                    let mut s = vec![Complex::new(0.0f32, 0.0f32); DF_HALF];
                    let m = DF_NF.min(nfft);
                    cache.rfft_c(&sig[..m], DF_NF, &mut s);
                    specs.push(s);
                }
            }
            self.room_fft_cache = RoomFftCache::Linear { specs };
        } else {
            let mut specs = Vec::with_capacity(n_groups * 2);
            for g in 0..n_groups {
                self.build_room_base(g, &mut sig, &mut scratch);
                for sig in &sig {
                    let m = DF_NF.min(nfft);
                    cache.rfft_c(&sig[..m], DF_NF, &mut lin_spec);
                    specs.push(Pruned256To65536::transpose_room_spec(&lin_spec));
                }
            }
            self.room_fft_cache = RoomFftCache::Transposed { specs };
        }
        self.fft_cache = cache;
        self.sos_scratch = scratch;
        self.room_fft_dirty = false;
    }

    /// Ensure Stage 6 `room_eq_cache` is up to date (frees Stage 5 FFT cache).
    fn ensure_room_eq(&mut self) {
        if !self.room_eq_dirty {
            return;
        }
        self.room_fft_cache = RoomFftCache::None;
        let Some(n_groups) = self.linear_group_count() else {
            self.room_eq_cache = None;
            self.room_eq_dirty = false;
            return;
        };
        if n_groups == 0 || self.room_nfft == 0 || self.crop == 0 || self.eq_fir.is_empty() {
            self.room_eq_cache = None;
            self.room_eq_dirty = false;
            return;
        }
        let nfft = self.room_nfft;
        let crop = self.crop;
        let full_n = self.eq_n;
        let mut sig = [vec![0f32; nfft], vec![0f32; nfft]];
        let mut full = vec![0f32; full_n.max(2)];
        let mut scratch = std::mem::take(&mut self.sos_scratch);
        let mut cache = std::mem::take(&mut self.fft_cache);

        // Ensure full-size EQ plan exists
        if !self.eq_plans.contains_key(&full_n) {
            let p = ConvPlan::build(&mut cache, &self.eq_fir, full_n);
            self.eq_plans.insert(full_n, p);
        }

        let mut sigs = Vec::with_capacity(n_groups * 2);
        let mut suffix_max = Vec::with_capacity(n_groups * 2);
        let n_blocks = crop.div_ceil(256);

        for g in 0..n_groups {
            self.build_room_base(g, &mut sig, &mut scratch);
            for sig in &sig {
                let plan = self.eq_plans.get(&full_n).unwrap();
                let take = crop.min(nfft);
                cache.convolve_real_c(&sig[..take], plan, &mut full);
                let mut eq_sig = full[..crop].to_vec();
                if !self.legacy.is_empty() {
                    legacy_eq_inplace(&mut eq_sig, &self.legacy);
                }
                // Build block-wise suffix max (stride 256) for O(1) tail max
                let mut smax = vec![0.0f32; n_blocks + 1];
                let mut running = 0.0f32;
                for b in (0..n_blocks).rev() {
                    let s0 = b * 256;
                    let s1 = (s0 + 256).min(crop);
                    let m = max_abs_f32(&eq_sig[s0..s1]);
                    if m > running {
                        running = m;
                    }
                    smax[b] = running;
                }
                sigs.push(eq_sig);
                suffix_max.push(smax);
            }
        }
        self.fft_cache = cache;
        self.sos_scratch = scratch;
        self.room_eq_cache = Some(RoomEqCache {
            sigs,
            suffix_max,
        });
        self.room_eq_dirty = false;
    }

    #[inline]
    fn get_or_build_eq_plan<'a>(
        plans: &'a mut HashMap<usize, ConvPlan>,
        cache: &mut FftCache,
        eq_fir: &[f32],
        plan_n: usize,
    ) -> &'a ConvPlan {
        plans
            .entry(plan_n)
            .or_insert_with(|| ConvPlan::build(cache, eq_fir, plan_n))
    }

    /// Full reset + SOFA upload (js/ash-worker.js `initSofa`).
    #[allow(clippy::too_many_arguments)]
    pub fn sofa_init(
        &mut self,
        fs: i32,
        n_meas: usize,
        n_recv: usize,
        ir_len: usize,
        ir_flat: &[f32],
        positions: &[f32],
        populate: usize,
        lp_sos: &[f64],
        fix_kind: i32,
        fix_a: f64,
        fix_b: f64,
    ) {
        self.reset_data();
        self.sofa_fs = fs;
        self.n_meas = n_meas;
        self.n_recv = n_recv.max(1);
        self.ir_len = ir_len;
        self.ir_flat = ir_flat.to_vec();
        self.positions = positions.to_vec();
        self.populate = populate;
        self.lp_sos = lp_sos.to_vec();
        self.fix_kind = fix_kind;
        self.fix_a = fix_a;
        self.fix_b = fix_b;
    }

    /// Phase 1 of sharded SOFA upload: positions + metadata only.
    #[allow(clippy::too_many_arguments)]
    pub fn sofa_init_positions(
        &mut self,
        fs: i32,
        n_meas: usize,
        n_recv: usize,
        ir_len: usize,
        positions: &[f32],
        populate: usize,
        lp_sos: &[f64],
        fix_kind: i32,
        fix_a: f64,
        fix_b: f64,
    ) {
        self.reset_data();
        self.sofa_fs = fs;
        self.n_meas = n_meas;
        self.n_recv = n_recv.max(1);
        self.ir_len = ir_len;
        self.positions = positions.to_vec();
        self.populate = populate;
        self.lp_sos = lp_sos.to_vec();
        self.fix_kind = fix_kind;
        self.fix_a = fix_a;
        self.fix_b = fix_b;
    }

    /// Phase 2: install this worker's IR subset + sorted global-index remap.
    pub fn set_ir_subset(&mut self, flat: &[f32], remap: &[i32]) {
        self.ir_flat = flat.to_vec();
        self.ir_remap = remap.to_vec();
    }

    /// Nearest measurement index per (elevation, azimuth) cell, in argument order.
    pub fn nearest_rows(&self, eis: &[i32], out: &mut [i32]) {
        for (pos, &ei) in eis.iter().enumerate() {
            let elev = ei as f32 * 5.0 - 60.0;
            for az in 0..AZIMS {
                out[pos * AZIMS + az] = self.nearest(az as f32 * 5.0, elev) as i32;
            }
        }
    }

    #[inline]
    fn map_ir_idx(&self, global_idx: usize) -> usize {
        if self.ir_remap.is_empty() {
            return global_idx;
        }
        match self.ir_remap.binary_search(&(global_idx as i32)) {
            Ok(i) => i,
            Err(i) => i.min(self.ir_remap.len() - 1),
        }
    }

    pub fn set_resample_taps(&mut self, taps: &[f32], up: i64, down: i64, half_len: i64) {
        self.rs_taps = taps.to_vec();
        self.rs_up = up;
        self.rs_down = down;
        self.rs_half = half_len;
    }

    fn nearest(&self, target_az: f32, target_el: f32) -> usize {
        let (mut t_az, mut t_el) = (target_az, target_el);
        if self.fix_kind != 0 {
            match self.fix_kind {
                1 => t_az = ((-t_az) % 360.0 + 360.0) % 360.0,
                2 => t_az = (t_az + 180.0) % 360.0,
                3 => t_az = (t_az + 90.0) % 360.0,
                4 => t_az = (((t_az - 90.0) % 360.0) + 360.0) % 360.0,
                5 => t_el = -t_el,
                6 => t_az = (((t_az + 180.0) % 360.0) + 360.0) % 360.0,
                7 => t_az = (((t_az + self.fix_a as f32) % 360.0) + 360.0) % 360.0,
                8 => t_el += self.fix_b as f32,
                _ => {}
            }
            t_el = t_el.clamp(-90.0, 90.0);
        }
        let mut best_idx = 0usize;
        let mut best_dist_sq = f32::INFINITY;
        let pos = &self.positions;
        for i in 0..self.n_meas {
            let d_az = pos[i * 3] - t_az;
            let d_el = pos[i * 3 + 1] - t_el;
            let d2 = d_el * d_el + d_az * d_az;
            if d2 < best_dist_sq {
                best_dist_sq = d2;
                best_idx = i;
                if d2 == 0.0 {
                    return i;
                }
            }
        }
        best_idx
    }

    /// Compute peak-alignment shift directly on borrowed 44.1k raw slices (zero heap alloc).
    fn compute_shift_44k(&self, local_idx: usize, lp_buf: &mut Vec<f32>) -> i32 {
        let mut earliest = usize::MAX;
        for c in 0..2 {
            let rec = c.min(self.n_recv - 1);
            let base = (local_idx * self.n_recv + rec) * self.ir_len;
            let raw = &self.ir_flat[base..base + self.ir_len];
            lp_buf.clear();
            lp_buf.extend_from_slice(raw);
            if !self.lp_sos.is_empty() {
                sos_filter_inplace(lp_buf, &self.lp_sos, None);
            }
            let mut bi = 0usize;
            for i in 1..lp_buf.len() {
                if lp_buf[i] > lp_buf[bi] {
                    bi = i;
                }
            }
            if bi < earliest {
                earliest = bi;
            }
        }
        let prep_target = 58usize.min(self.ir_len.saturating_sub(1));
        prep_target as i32 - earliest as i32
    }

    /// Prepare one SOFA source pair (resample + LP peak detect).
    fn prepare_idx(&self, idx: usize, lp_buf: &mut Vec<f32>) -> ([Vec<f32>; 2], i32) {
        let mut chans: [Vec<f32>; 2] = [Vec::new(), Vec::new()];
        let local_idx = self.map_ir_idx(idx);
        let need_rs = self.sofa_fs != 44100 && !self.rs_taps.is_empty();
        let mut earliest = usize::MAX;
        for (c, chan) in chans.iter_mut().enumerate() {
            let rec = c.min(self.n_recv - 1);
            let base = (local_idx * self.n_recv + rec) * self.ir_len;
            let raw = &self.ir_flat[base..base + self.ir_len];
            if need_rs {
                let n_in = raw.len() as i64;
                let n_out = (n_in * self.rs_up / self.rs_down
                    + if (n_in * self.rs_up) % self.rs_down != 0 { 1 } else { 0 }) as usize;
                let mut out = vec![0f32; n_out];
                if n_out > 0 {
                    resample_poly(raw, &self.rs_taps, self.rs_up, self.rs_down, self.rs_half, &mut out);
                }
                *chan = out;
            } else {
                *chan = raw.to_vec();
            }
            lp_buf.clear();
            lp_buf.extend_from_slice(chan);
            if !self.lp_sos.is_empty() {
                sos_filter_inplace(lp_buf, &self.lp_sos, None);
            }
            let mut bi = 0usize;
            for i in 1..lp_buf.len() {
                if lp_buf[i] > lp_buf[bi] {
                    bi = i;
                }
            }
            if bi < earliest {
                earliest = bi;
            }
        }
        let prep_target = 58usize.min(chans[0].len().min(chans[1].len()).saturating_sub(1));
        (chans, prep_target as i32 - earliest as i32)
    }

    /// js/ash-worker.js `buildRows`: zero-alloc fast path for 44.1k SOFAs/NPYs, memoized
    /// resampled cache for non-44.1k SOFAs.
    pub fn build_rows(&mut self, eis: &[i32], nearest_out: &mut [i32]) {
        self.cell_norms.clear();
        let full = ELEVS * AZIMS * 2 * HRIR;
        if self.grid.len() != full {
            self.grid.resize(full, 0.0);
        }
        for &ei in eis {
            let ei = ei as usize;
            let row_base = ei * AZIMS * 2 * HRIR;
            self.grid[row_base..row_base + AZIMS * 2 * HRIR].fill(0.0);
        }
        let need_rs = self.sofa_fs != 44100 && !self.rs_taps.is_empty();
        let mut lp_buf: Vec<f32> = Vec::with_capacity(self.ir_len);

        if !need_rs {
            // Fast zero-alloc path: borrow directly from `self.ir_flat`, cache only `shift`.
            let mut shift_cache: HashMap<usize, i32> = HashMap::new();
            let copy_n = self.populate.min(self.ir_len).min(HRIR);
            let slen = self.ir_len;
            for (pos, &ei_raw) in eis.iter().enumerate() {
                let ei = ei_raw as usize;
                let elev = (ei as f32) * 5.0 - 60.0;
                for az in 0..AZIMS {
                    let idx = self.nearest(az as f32 * 5.0, elev);
                    nearest_out[pos * AZIMS + az] = idx as i32;
                    let local_idx = self.map_ir_idx(idx);
                    let sh = *shift_cache
                        .entry(local_idx)
                        .or_insert_with(|| self.compute_shift_44k(local_idx, &mut lp_buf));
                    for c in 0..2 {
                        let rec = c.min(self.n_recv - 1);
                        let base = (local_idx * self.n_recv + rec) * slen;
                        let off = cell_offset(ei, az, c);
                        let src_start = (-sh).max(0) as usize;
                        let dst_start = sh.max(0) as usize;
                        if dst_start < copy_n && src_start < slen {
                            let n_copy = (copy_n - dst_start).min(slen - src_start);
                            self.grid[off + dst_start..off + dst_start + n_copy]
                                .copy_from_slice(&self.ir_flat[base + src_start..base + src_start + n_copy]);
                        }
                    }
                }
                self.present[ei] = true;
            }
            return;
        }

        let mut prep_cache: HashMap<usize, ([Vec<f32>; 2], i32)> = HashMap::new();
        for (pos, &ei_raw) in eis.iter().enumerate() {
            let ei = ei_raw as usize;
            let elev = (ei as f32) * 5.0 - 60.0;
            for az in 0..AZIMS {
                let idx = self.nearest(az as f32 * 5.0, elev);
                nearest_out[pos * AZIMS + az] = idx as i32;
                let (chans, shift) = prep_cache
                    .entry(idx)
                    .or_insert_with(|| self.prepare_idx(idx, &mut lp_buf));
                let copy_n = self.populate.min(chans[0].len()).min(HRIR);
                let sh = *shift;
                for (c, src) in chans.iter().enumerate() {
                    let off = cell_offset(ei, az, c);
                    let slen = src.len();
                    for i in 0..copy_n {
                        let s_idx = i as i32 - sh;
                        let v = if s_idx >= 0 && (s_idx as usize) < slen {
                            src[s_idx as usize]
                        } else {
                            0.0
                        };
                        self.grid[off + i] = v;
                    }
                }
            }
            self.present[ei] = true;
        }
    }

    pub fn collect_rows(&self, eis: &[i32], out: &mut [f32]) {
        let per = AZIMS * 2 * HRIR;
        for (pos, &ei) in eis.iter().enumerate() {
            let ei = ei as usize;
            out[pos * per..(pos + 1) * per]
                .copy_from_slice(&self.grid[ei * per..(ei + 1) * per]);
        }
    }

    pub fn scale_rows(&mut self, factor: f32) {
        self.cell_norms.clear();
        for ei in 0..ELEVS {
            if !self.present[ei] {
                continue;
            }
            let base = ei * AZIMS * 2 * HRIR;
            scale_f32_inplace(&mut self.grid[base..base + AZIMS * 2 * HRIR], factor);
        }
    }

    pub fn force_symmetry(&mut self, mirror_left: bool) {
        self.cell_norms.clear();
        let mut tmp = [0f32; HRIR];
        for ei in 0..ELEVS {
            if !self.present[ei] {
                continue;
            }
            for azim in 0..AZIMS {
                let active = if mirror_left {
                    azim <= AZIMS / 2
                } else {
                    azim >= AZIMS / 2 || azim == 0
                };
                if !active {
                    continue;
                }
                let mut az_mirror = AZIMS - azim;
                if az_mirror == AZIMS {
                    az_mirror = 0;
                }
                for chan in 0..2 {
                    let (src_ch, dst_ch) = if chan == 0 { (1usize, 0usize) } else { (0usize, 1usize) };
                    let src_off = cell_offset(ei, az_mirror, src_ch);
                    tmp.copy_from_slice(&self.grid[src_off..src_off + HRIR]);
                    let dst_off = cell_offset(ei, azim, dst_ch);
                    self.grid[dst_off..dst_off + HRIR].copy_from_slice(&tmp);
                }
            }
        }
    }

    /// js/ash-worker.js `dfEqRows`: per-elevation dB-mean magnitude (256->65536 pruned rFFT
    /// + vectorized SIMD128 `pow_to_db`).
    pub fn df_eq_rows(&mut self, eis: &[i32], out: &mut [f32]) {
        let mut cache = std::mem::take(&mut self.fft_cache);
        let pruned = cache.pruned_256();
        let mut sum_db_t = Box::new([0.0f64; 32769]);
        for (pos, &ei) in eis.iter().enumerate() {
            let ei = ei as usize;
            sum_db_t.fill(0.0);
            let mut count = 0usize;
            for az in 0..AZIMS {
                for ch in 0..2 {
                    let off = cell_offset(ei, az, ch);
                    pruned.accum_pow_db_transposed(&self.grid[off..off + HRIR], &mut sum_db_t);
                    count += 1;
                }
            }
            let seg = &mut out[pos * DF_HALF..(pos + 1) * DF_HALF];
            if count > 0 {
                Pruned256To65536::untranspose_db(&sum_db_t, 1.0 / count as f64, seg);
            } else {
                seg.fill(0.0);
            }
        }
        self.fft_cache = cache;
    }

    /// js/ash-worker.js `applyFir256`: planned FFT convolution per cell, keep first 256.
    pub fn apply_fir256(&mut self, fir: &[f32], eis: &[i32]) {
        self.cell_norms.clear();
        let mut cache = std::mem::take(&mut self.fft_cache);
        let plan_n = next_pow2(HRIR + fir.len() - 1);
        let plan = ConvPlan::build(&mut cache, fir, plan_n);
        let mut full = vec![0f32; plan_n];
        let keep = HRIR.min(HRIR + fir.len() - 1);
        for &ei in eis {
            let ei = ei as usize;
            for az in 0..AZIMS {
                for ch in 0..2 {
                    let off = cell_offset(ei, az, ch);
                    let mut cell = [0f32; HRIR];
                    cell.copy_from_slice(&self.grid[off..off + HRIR]);
                    cache.convolve_real_c(&cell, &plan, &mut full);
                    self.grid[off..off + keep].copy_from_slice(&full[..keep]);
                }
            }
        }
        self.fft_cache = cache;
    }

    pub fn apply_lf_suppression(&mut self, sos: &[f64], zero_phase: bool, eis: &[i32]) {
        if sos.is_empty() {
            return;
        }
        self.cell_norms.clear();
        let mut tmp = [0f32; HRIR];
        let mut scratch = std::mem::take(&mut self.sos_scratch);
        for &ei in eis {
            let ei = ei as usize;
            for az in 0..AZIMS {
                for ch in 0..2 {
                    let off = cell_offset(ei, az, ch);
                    tmp.copy_from_slice(&self.grid[off..off + HRIR]);
                    if zero_phase {
                        sos_filtfilt_inplace(&mut tmp, sos, &mut scratch);
                    } else {
                        sos_filter_inplace(&mut tmp, sos, None);
                    }
                    self.grid[off..off + HRIR].copy_from_slice(&tmp);
                }
            }
        }
        self.sos_scratch = scratch;
    }

    pub fn set_room(&mut self, sector: &[f32], n_sec: usize, custom: &[f32], fl_az: f32, fr_az: f32, nfft: usize) {
        self.room_sector.clear();
        self.room_sector.extend_from_slice(sector);
        self.n_sec = n_sec;
        self.sector_slots.clear();
        self.n_sec_slots = n_sec;
        self.room_custom.clear();
        self.room_custom.extend_from_slice(custom);
        self.fl_az = fl_az;
        self.fr_az = fr_az;
        self.room_nfft = nfft;
        self.invalidate_room();
    }

    /// Zero-copy direct-write helpers so JS glue can stream large room/grid/sub
    /// payloads directly into resident `Vec<f32>` buffers without doubling peak
    /// WASM linear memory via `alloc_bytes` + copy.
    pub fn room_sector_write_ptr(&mut self, len: usize) -> usize {
        self.room_fft_cache = RoomFftCache::None;
        self.room_eq_cache = None;
        self.room_sector.clear();
        self.room_sector.resize(len, 0.0);
        if len == 0 { 0 } else { self.room_sector.as_mut_ptr() as usize }
    }

    pub fn room_custom_write_ptr(&mut self, len: usize) -> usize {
        self.room_fft_cache = RoomFftCache::None;
        self.room_eq_cache = None;
        self.room_custom.clear();
        self.room_custom.resize(len, 0.0);
        if len == 0 { 0 } else { self.room_custom.as_mut_ptr() as usize }
    }

    pub fn commit_room(&mut self, n_sec: usize, has_custom: bool, fl_az: f32, fr_az: f32, nfft: usize) {
        if n_sec == 0 {
            self.room_sector = Vec::new();
        }
        if !has_custom {
            self.room_custom = Vec::new();
        }
        self.n_sec = n_sec;
        self.sector_slots.clear();
        self.n_sec_slots = n_sec;
        self.fl_az = fl_az;
        self.fr_az = fr_az;
        self.room_nfft = nfft;
        self.invalidate_room();
    }

    /// Commit sector-sharded room: `room_sector` holds only `n_slots` sectors
    /// (typically 1 per worker instead of all 7!), and `slot_map` (length `n_sec`)
    /// maps each global sector id to its local slot (`-1` if not resident).
    #[allow(clippy::too_many_arguments)]
    pub fn commit_room_slots(
        &mut self,
        slot_map: &[i32],
        n_sec: usize,
        n_slots: usize,
        has_custom: bool,
        fl_az: f32,
        fr_az: f32,
        nfft: usize,
    ) {
        if n_sec == 0 || n_slots == 0 {
            self.room_sector = Vec::new();
            self.sector_slots = Vec::new();
            self.n_sec_slots = 0;
        } else {
            self.sector_slots.clear();
            self.sector_slots.extend_from_slice(slot_map);
            self.n_sec_slots = n_slots;
        }
        if !has_custom {
            self.room_custom = Vec::new();
        }
        self.n_sec = n_sec;
        self.fl_az = fl_az;
        self.fr_az = fr_az;
        self.room_nfft = nfft;
        self.invalidate_room();
    }

    pub fn grid_row_write_ptr(&mut self, ei: usize) -> usize {
        self.cell_norms.clear();
        self.ir_flat = Vec::new();
        self.ir_remap = Vec::new();
        let full = ELEVS * AZIMS * 2 * HRIR;
        if self.grid.len() != full {
            self.grid.resize(full, 0.0);
        }
        if ei >= ELEVS {
            return 0;
        }
        self.present[ei] = true;
        unsafe { self.grid.as_mut_ptr().add(ei * AZIMS * 2 * HRIR) as usize }
    }

    pub fn lf_sub_write_ptr(&mut self, len: usize) -> usize {
        self.lf_sub.clear();
        self.lf_sub.resize(len, 0.0);
        if len == 0 { 0 } else { self.lf_sub.as_mut_ptr() as usize }
    }

    pub fn commit_lf(&mut self, has_sub: bool, hp: &[f64], fb: bool, inv_avg_b: f64, active: bool) {
        if !has_sub {
            self.lf_sub = Vec::new();
        }
        self.lf_hp.clear();
        self.lf_hp.extend_from_slice(hp);
        self.lf_fb = fb;
        self.lf_inv_avg_b = inv_avg_b;
        self.lf_active = active;
        self.invalidate_room();
    }

    pub fn grid_write_ptr(&mut self) -> usize {
        self.cell_norms.clear();
        // Free SOFA IRs BEFORE allocating/sizing grid to minimize peak memory.
        self.ir_flat = Vec::new();
        self.ir_remap = Vec::new();
        let full = ELEVS * AZIMS * 2 * HRIR;
        if self.grid.len() != full {
            self.grid.resize(full, 0.0);
        }
        self.grid.as_mut_ptr() as usize
    }

    pub fn commit_grid(&mut self) {
        self.present = [true; ELEVS];
    }

    pub fn set_lf(&mut self, sub: &[f32], hp: &[f64], fb: bool, inv_avg_b: f64, active: bool) {
        self.lf_sub.clear();
        self.lf_sub.extend_from_slice(sub);
        self.lf_hp.clear();
        self.lf_hp.extend_from_slice(hp);
        self.lf_fb = fb;
        self.lf_inv_avg_b = inv_avg_b;
        self.lf_active = active;
        self.invalidate_room();
    }

    pub fn set_eq(&mut self, eq: &[f32], crop: usize, legacy: &[f64]) {
        // Free Stage 5 FFT cache right away so Stage 5 & 6 caches never coexist.
        self.room_fft_cache = RoomFftCache::None;
        let plan_n = next_pow2(crop + eq.len().saturating_sub(1).max(1)).max(2);
        self.eq_fir.clear();
        self.eq_fir.extend_from_slice(eq);
        self.eq_n = plan_n;
        self.eq_l2 = l2_norm(eq);
        let (head, rest) = eq.split_at(eq.len().min(HRIR));
        self.eq_split_l2 = [l2_norm(head), l2_norm(rest)];
        self.eq_plans.clear();
        self.crop = crop;
        self.legacy.clear();
        self.legacy.extend_from_slice(legacy);
        self.room_eq_cache = None;
        self.room_eq_dirty = true;
    }

    pub fn set_grid(&mut self, flat: &[f32]) {
        self.cell_norms.clear();
        let full = ELEVS * AZIMS * 2 * HRIR;
        if flat.len() == full {
            if self.grid.len() != full {
                self.grid.resize(full, 0.0);
            }
            self.grid.copy_from_slice(flat);
            self.present = [true; ELEVS];
            // Free SOFA IRs once the full assembled grid is resident!
            self.ir_flat = Vec::new();
            self.ir_remap = Vec::new();
        }
    }

    /// One (elevation, azimuth-range) tile of df_calib: raw dB partial sums
    /// (NO division) into `out` (DF_HALF). Uses linearity decomposition:
    /// - `!lf_active`: pruned 256->65536 RFFT + transposed precomputed room FFT.
    /// - `lf_active`: sparse SOS cell filter + 65536 realfft + precomputed room FFT.
    /// The SIMD build uses the split-complex kernel (`df_calib_soa`) instead.
    pub fn df_calib_range(&mut self, ei: usize, az0: usize, az1: usize, out: &mut [f32]) {
        #[cfg(all(target_arch = "wasm32", target_feature = "simd128"))]
        if self.df_calib_soa(&[ei as i32], az0, az1, out) {
            return;
        }
        self.ensure_room_fft();
        let az_end = az1.min(AZIMS);
        let g_scale = self.lf_inv_avg_b as f32;
        let nfft = self.room_nfft;

        // Fast path 1: LF inactive -> 256-sample pruned RFFT!
        if !self.lf_active && self.linear_group_count().is_some() {
            let mut cache = std::mem::take(&mut self.fft_cache);
            let pruned = cache.pruned_256();
            let mut sum_db_t = Box::new([0.0f64; 32769]);
            let mut cell = [0.0f32; HRIR];
            match &self.room_fft_cache {
                RoomFftCache::Transposed { specs, .. } => {
                    for az in az0..az_end {
                        let group = self.linear_group_for_az((az * 5) as f32);
                        for ear in 0..2 {
                            let off = cell_offset(ei, az, ear);
                            if g_scale == 1.0 {
                                cell.copy_from_slice(&self.grid[off..off + HRIR]);
                            } else {
                                for (dst, &src) in cell.iter_mut().zip(&self.grid[off..off + HRIR]) {
                                    *dst = src * g_scale;
                                }
                            }
                            pruned.accum_add_pow_db_transposed(
                                &cell,
                                &specs[group * 2 + ear],
                                &mut sum_db_t,
                            );
                        }
                    }
                }
                RoomFftCache::None => {
                    for az in az0..az_end {
                        for ear in 0..2 {
                            let off = cell_offset(ei, az, ear);
                            if g_scale == 1.0 {
                                cell.copy_from_slice(&self.grid[off..off + HRIR]);
                            } else {
                                for (dst, &src) in cell.iter_mut().zip(&self.grid[off..off + HRIR]) {
                                    *dst = src * g_scale;
                                }
                            }
                            pruned.accum_pow_db_transposed(&cell, &mut sum_db_t);
                        }
                    }
                }
                RoomFftCache::Linear { .. } => unreachable!(),
            }
            Pruned256To65536::untranspose_db(&sum_db_t, 1.0, out);
            self.fft_cache = cache;
            return;
        }

        // Fast path 2: LF active + linear group decomposition -> sparse SOS cell + realfft
        if self.lf_active && self.linear_group_count().is_some() {
            let mut cache = std::mem::take(&mut self.fft_cache);
            let mut sos_scratch = std::mem::take(&mut self.sos_scratch);
            let mut cell_lf = std::mem::take(&mut self.cell_lf_buf);
            let mut spec = std::mem::take(&mut self.spec_scratch);
            let mut sum_db = vec![0.0f64; DF_HALF];
            let mut norms = std::mem::take(&mut self.cell_norms);
            norms.resize(ELEVS * AZIMS * 2, f64::NAN);

            for az in az0..az_end {
                let group = self.linear_group_for_az((az * 5) as f32);
                let lens = sos_filter_sparse_pair(
                    self.cell_pair(ei, az),
                    g_scale,
                    nfft,
                    &self.lf_hp,
                    self.lf_fb,
                    &mut sos_scratch,
                    &mut cell_lf,
                );
                for ear in 0..2 {
                    let m = lens[ear].min(DF_NF);
                    norms[(ei * AZIMS + az) * 2 + ear] = l2_norm(&cell_lf[ear][..lens[ear]]);
                    let room = match &self.room_fft_cache {
                        RoomFftCache::Linear { specs } => Some(&specs[group * 2 + ear][..]),
                        _ => None,
                    };
                    cache.accum_rfft64k_pow_db(&cell_lf[ear][..m], room, &mut spec, &mut sum_db);
                }
            }
            for b in 0..DF_HALF {
                out[b] = sum_db[b] as f32;
            }
            self.fft_cache = cache;
            self.sos_scratch = sos_scratch;
            self.cell_lf_buf = cell_lf;
            self.cell_norms = norms;
            self.spec_scratch = spec;
            return;
        }

        // General fallback (only if both sector + custom rooms set simultaneously)
        let mut cache = std::mem::take(&mut self.fft_cache);
        let mut sig_l = vec![0f32; nfft];
        let mut sig_r = vec![0f32; nfft];
        let mut spec = vec![Complex::new(0.0f32, 0.0f32); DF_HALF];
        let mut scratch = std::mem::take(&mut self.sos_scratch);
        let mut sum_db = vec![0.0f64; DF_HALF];
        for az in az0..az_end {
            let az_deg = (az * 5) as f32;
            let off_l = cell_offset(ei, az, 0);
            let off_r = cell_offset(ei, az, 1);
            let mut cell_l = [0f32; HRIR];
            let mut cell_r = [0f32; HRIR];
            cell_l.copy_from_slice(&self.grid[off_l..off_l + HRIR]);
            cell_r.copy_from_slice(&self.grid[off_r..off_r + HRIR]);
            self.build_pair_cells(&cell_l, &cell_r, az_deg, &mut sig_l, &mut sig_r);
            for ear in 0..2 {
                if ear == 0 {
                    self.apply_lf(&mut sig_l, 0, &mut scratch);
                } else {
                    self.apply_lf(&mut sig_r, 1, &mut scratch);
                }
                let sig = if ear == 0 { &sig_l } else { &sig_r };
                let m = DF_NF.min(sig.len());
                cache.rfft_c(&sig[..m], DF_NF, &mut spec);
                accum_spec_pow_db(&spec, &mut sum_db);
            }
        }
        for b in 0..DF_HALF {
            out[b] = sum_db[b] as f32;
        }
        self.fft_cache = cache;
        self.sos_scratch = scratch;
    }

    /// dB sum over whole elevations (azimuths `az0..az1`, both ears).
    pub fn df_calib_sum(&mut self, eis: &[i32], az0: usize, az1: usize, out: &mut [f32]) {
        out[..DF_HALF].fill(0.0);
        let mut part = vec![0.0f32; DF_HALF];
        // Four elevations per pass keep the cells in L2 next to the room.
        for eis in eis.chunks(4) {
            #[cfg(all(target_arch = "wasm32", target_feature = "simd128"))]
            if self.df_calib_soa(eis, az0, az1, &mut part) {
                for (o, p) in out.iter_mut().zip(&part) {
                    *o += p;
                }
                continue;
            }
            for &ei in eis {
                self.df_calib_range(ei as usize, az0, az1, &mut part);
                for (o, p) in out.iter_mut().zip(&part) {
                    *o += p;
                }
            }
        }
    }

    /// Closed form of the current LF high-pass in `df_soa` (kept across
    /// sessions); false if the filter has none.
    #[cfg(all(target_arch = "wasm32", target_feature = "simd128"))]
    fn ensure_ring(&mut self) -> bool {
        use crate::ringdown::RingDown;
        let st = self.df_soa.get_or_insert_with(|| DfSoaState {
            fft: DfSoa::new(),
            key: Vec::new(),
            ring: None,
            lf: Vec::new(),
            rooms: None,
        });
        let mut key = self.lf_hp.clone();
        key.push(self.lf_fb as u8 as f64);
        if st.key != key {
            st.ring = if self.lf_hp.is_empty() {
                None
            } else {
                RingDown::new(&mut self.fft_cache, &self.lf_hp, self.lf_fb)
            };
            st.lf = st.ring.iter().flat_map(|r| &r.lf).map(|s| DfSoa::lf_basis(s)).collect();
            st.key = key;
        }
        st.ring.is_some()
    }

    #[cfg(all(target_arch = "wasm32", target_feature = "simd128"))]
    fn df_calib_soa(&mut self, eis: &[i32], az0: usize, az1: usize, out: &mut [f32]) -> bool {
        use crate::ringdown::BODY;
        let Some(n_groups) = self.linear_group_count() else {
            return false;
        };
        let filtered = self.lf_active && !self.lf_hp.is_empty();
        if !self.ensure_ring() && filtered {
            return false;
        }
        let mut st = self.df_soa.take().unwrap();
        if st.rooms.is_none() {
            let mut rooms = Vec::new();
            if n_groups > 0 && self.room_nfft > 0 {
                let mut sig = [vec![0f32; self.room_nfft], vec![0f32; self.room_nfft]];
                let mut scratch = std::mem::take(&mut self.sos_scratch);
                let mut spec = vec![Complex::new(0.0f32, 0.0); DF_HALF];
                for g in 0..n_groups {
                    self.build_room_base(g, &mut sig, &mut scratch);
                    for sig in &sig {
                        self.fft_cache.rfft_c(&sig[..DF_NF.min(sig.len())], DF_NF, &mut spec);
                        rooms.push(DfSoa::transpose(&spec));
                    }
                }
                self.sos_scratch = scratch;
            }
            st.rooms = Some(rooms);
        }
        let rooms = st.rooms.as_ref().unwrap();
        let ring = if filtered { st.ring.as_ref() } else { None };
        let nb = ring.map_or(0, |r| r.nb);
        let len = if filtered { BODY } else { HRIR };
        let az1 = az1.min(AZIMS);
        let per = az1.saturating_sub(az0) * 2;
        let n = per * eis.len();
        let g_scale = self.lf_inv_avg_b as f32;
        let mut bodies = vec![0.0f32; n * len];
        let mut coefs = vec![0.0f32; n * nb];
        let mut norms = std::mem::take(&mut self.cell_norms);
        norms.resize(ELEVS * AZIMS * 2, f64::NAN);
        for i in 0..n {
            let ei = eis[i / per] as usize;
            let (az, ear) = (az0 + i % per / 2, i % 2);
            let cell = self.cell_pair(ei, az)[ear];
            let body = &mut bodies[i * len..(i + 1) * len];
            norms[(ei * AZIMS + az) * 2 + ear] = match ring {
                Some(r) => {
                    let [head, tail] = r.apply(cell, g_scale, body, &mut coefs[i * nb..(i + 1) * nb]);
                    head.hypot(tail)
                }
                None => {
                    body.copy_from_slice(cell);
                    scale_f32_inplace(body, g_scale);
                    l2_norm(body)
                }
            };
        }
        self.cell_norms = norms;
        let items: Vec<Item> = (0..n)
            .map(|i| Item {
                x: &bodies[i * len..(i + 1) * len],
                room: (!rooms.is_empty())
                    .then(|| &rooms[self.linear_group_for_az(((az0 + i % per / 2) * 5) as f32) * 2 + i % 2][..]),
                coef: &coefs[i * nb..(i + 1) * nb],
            })
            .collect();
        st.fft.accumulate(&items, &st.lf, out);
        drop(items);
        self.df_soa = Some(st);
        true
    }

    /// js/ash-worker.js `dfCalib`: per-elevation fused raw-BrIr + LF + rFFT dB means.
    pub fn df_calib(&mut self, eis: &[i32], out: &mut [f32]) {
        let mut tile = vec![0f32; DF_HALF];
        let inv_cnt = 1.0f32 / (AZIMS * 2) as f32;
        for (pos, &ei) in eis.iter().enumerate() {
            self.df_calib_range(ei as usize, 0, AZIMS, &mut tile);
            let seg = &mut out[pos * DF_HALF..(pos + 1) * DF_HALF];
            for b in 0..DF_HALF {
                seg[b] = tile[b] * inv_cnt;
            }
        }
    }

    /// js/ash-toolset.js `subBrirAlignAsh` (optimized single-pass chunk min/max over both
    /// polarities without redundant overlap evaluation or inner `rem_euclid`).
    pub fn align_sub_brir(
        &mut self,
        sub: &[f32],
        brir_sample: &[f32],
        lp_sos: &[f64],
        f_crossover: f64,
        nfft: usize,
        out: &mut [f32],
    ) {
        let fs = 44100.0f64;
        let shift_quota = ((1.05 * fs) / f_crossover / 2.0) as i64;
        let min_shift = (-(shift_quota as f64) / 2.0 / 10.0).floor() as i64 * 10;
        let max_shift = ((shift_quota as f64) / 2.0 / 10.0).ceil() as i64 * 10;
        let peak_window = ((fs / f_crossover) * 0.95) as usize;
        if nfft == 0 || sub.len() < 2 * nfft || out.len() < 2 * nfft {
            return;
        }
        let mut work: Vec<f32> = sub[..2 * nfft].to_vec();
        // Band level from sub ch0.
        let mut cache = std::mem::take(&mut self.fft_cache);
        let mut spec = vec![Complex::new(0.0f32, 0.0f32); nfft / 2 + 1];
        cache.rfft_c(&work[..nfft], nfft, &mut spec);
        let fb0 = ((20.0 * nfft as f64 / fs) as usize).min(nfft / 2 + 1);
        let fb1 = ((170.0 * nfft as f64 / fs) as usize).min(nfft / 2 + 1);
        let (mut sum_s, mut cnt_s) = (0.0f64, 0usize);
        for c in &spec[fb0..fb1] {
            sum_s += (c.re * c.re + c.im * c.im).sqrt() as f64;
            cnt_s += 1;
        }
        let avg_mag = if cnt_s > 0 { sum_s / cnt_s as f64 } else { 0.0 };
        if avg_mag != 0.0 {
            let inv_g = (1.0 / avg_mag) as f32;
            scale_f32_inplace(&mut work, inv_g);
        }
        let mut brir_lp: Vec<f32> = brir_sample[..nfft.min(brir_sample.len())].to_vec();
        brir_lp.resize(nfft, 0.0);
        let mut sub_lp: Vec<f32> = work[..nfft].to_vec();
        let mut scratch = std::mem::take(&mut self.sos_scratch);
        sos_filtfilt_inplace(&mut brir_lp, lp_sos, &mut scratch);
        sos_filtfilt_inplace(&mut sub_lp, lp_sos, &mut scratch);
        self.fft_cache = cache;
        self.sos_scratch = scratch;

        // Evaluate both polarities (+1, -1) simultaneously without inner rem_euclid
        // and pre-aggregating into 25-sample chunks so overlapping hops don't
        // rescan the same samples 16x.
        let n = nfft as i64;
        let max_end = (47 * 25 + peak_window).min(nfft);
        let full_chunks = max_end / 25;
        let mut cmin_p = vec![0.0f32; full_chunks + 1];
        let mut cmax_p = vec![0.0f32; full_chunks + 1];
        let mut cmin_n = vec![0.0f32; full_chunks + 1];
        let mut cmax_n = vec![0.0f32; full_chunks + 1];
        let mut sum_p = vec![0.0f32; max_end];
        let mut sum_n = vec![0.0f32; max_end];

        let (mut best_p, mut shift_p) = (f64::NEG_INFINITY, min_shift);
        let (mut best_n, mut shift_n) = (f64::NEG_INFINITY, min_shift);
        let mut sh = min_shift;
        while sh < max_shift {
            // Fill sum_p[0..max_end] and sum_n[0..max_end] with wrapped index split
            let mut si = (-sh).rem_euclid(n) as usize;
            let mut i = 0usize;
            while i < max_end {
                let run = (max_end - i).min(nfft - si);
                for k in 0..run {
                    let b = brir_lp[i + k];
                    let s = sub_lp[si + k];
                    sum_p[i + k] = b + s;
                    sum_n[i + k] = b - s;
                }
                i += run;
                si = (si + run) % nfft;
            }
            // Precompute 25-sample chunk min/max
            for ch in 0..full_chunks {
                let base = ch * 25;
                let (mut mnp, mut mxp) = (sum_p[base], sum_p[base]);
                let (mut mnn, mut mxn) = (sum_n[base], sum_n[base]);
                for k in 1..25 {
                    let vp = sum_p[base + k];
                    let vn = sum_n[base + k];
                    if vp < mnp { mnp = vp; }
                    if vp > mxp { mxp = vp; }
                    if vn < mnn { mnn = vn; }
                    if vn > mxn { mxn = vn; }
                }
                cmin_p[ch] = mnp;
                cmax_p[ch] = mxp;
                cmin_n[ch] = mnn;
                cmax_n[ch] = mxn;
            }
            let (mut hp_best, mut hn_best) = (0.0f64, 0.0f64);
            for hop in 0..48usize {
                let start = hop * 25;
                let end = (start + peak_window).min(nfft);
                if end <= start {
                    continue;
                }
                let end_chunk = end / 25;
                let (mut mnp, mut mxp) = (f32::INFINITY, f32::NEG_INFINITY);
                let (mut mnn, mut mxn) = (f32::INFINITY, f32::NEG_INFINITY);
                for ch in hop..end_chunk {
                    if cmin_p[ch] < mnp { mnp = cmin_p[ch]; }
                    if cmax_p[ch] > mxp { mxp = cmax_p[ch]; }
                    if cmin_n[ch] < mnn { mnn = cmin_n[ch]; }
                    if cmax_n[ch] > mxn { mxn = cmax_n[ch]; }
                }
                for idx in (end_chunk * 25)..end {
                    let vp = sum_p[idx];
                    let vn = sum_n[idx];
                    if vp < mnp { mnp = vp; }
                    if vp > mxp { mxp = vp; }
                    if vn < mnn { mnn = vn; }
                    if vn > mxn { mxn = vn; }
                }
                let ppp = (mxp as f64) - (mnp as f64);
                let ppn = (mxn as f64) - (mnn as f64);
                if ppp > hp_best { hp_best = ppp; }
                if ppn > hn_best { hn_best = ppn; }
            }
            if hp_best > best_p {
                best_p = hp_best;
                shift_p = sh;
            }
            if hn_best > best_n {
                best_n = hn_best;
                shift_n = sh;
            }
            sh += 10;
        }

        let (chosen_shift, chosen_pol) = if best_p > best_n {
            (shift_p, 1.0f32)
        } else {
            (shift_n, -1.0f32)
        };
        for c in 0..2 {
            let src_base = c * nfft;
            let dst = &mut out[src_base..src_base + nfft];
            let mut si = (-chosen_shift).rem_euclid(nfft as i64) as usize;
            let mut i = 0usize;
            while i < nfft {
                let run = (nfft - i).min(nfft - si);
                for k in 0..run {
                    dst[i + k] = work[src_base + si + k] * chosen_pol;
                }
                i += run;
                si = (si + run) % nfft;
            }
            if chosen_shift < 0 {
                let tail_start = (nfft as i64 + chosen_shift) as usize;
                dst[tail_start..].fill(0.0);
                for (i, slot) in dst.iter_mut().enumerate().take(30.min(nfft)) {
                    let hann = 0.5 - 0.5 * (2.0 * std::f64::consts::PI * i as f64 / 59.0).cos();
                    *slot *= hann as f32;
                }
            }
        }
    }

    pub fn set_smooth(&mut self, data: &[f32]) {
        self.smooth.clear();
        self.smooth.extend_from_slice(data);
    }

    pub fn set_ctf_ref(&mut self, data: &[f32], nch: usize, nsamp: usize) {
        self.ctf_ref.clear();
        self.ctf_ref.extend_from_slice(data);
        self.ctf_nch = nch;
        self.ctf_nsamp = nsamp;
    }

    /// Partial dB sums over reference-matrix dirs (pruned 256->65536 when nsamp <= 256).
    pub fn ctf_db_sum_dirs(&mut self, dirs: &[i32], out: &mut [f32]) {
        let mut cache = std::mem::take(&mut self.fft_cache);
        if self.ctf_nsamp <= 256 {
            let pruned = cache.pruned_256();
            let mut sum_db_t = Box::new([0.0f64; 32769]);
            for &d in dirs {
                let d = d.max(0) as usize;
                for ch in 0..self.ctf_nch {
                    let base = (d * self.ctf_nch + ch) * self.ctf_nsamp;
                    if base + self.ctf_nsamp > self.ctf_ref.len() {
                        continue;
                    }
                    pruned.accum_pow_db_transposed(
                        &self.ctf_ref[base..base + self.ctf_nsamp],
                        &mut sum_db_t,
                    );
                }
            }
            Pruned256To65536::untranspose_db(&sum_db_t, 1.0, out);
        } else {
            let mut spec = vec![Complex::new(0.0f32, 0.0f32); DF_HALF];
            let mut sum_db = vec![0.0f64; DF_HALF];
            for &d in dirs {
                let d = d.max(0) as usize;
                for ch in 0..self.ctf_nch {
                    let base = (d * self.ctf_nch + ch) * self.ctf_nsamp;
                    if base + self.ctf_nsamp > self.ctf_ref.len() {
                        continue;
                    }
                    cache.rfft_c(&self.ctf_ref[base..base + self.ctf_nsamp], DF_NF, &mut spec);
                    accum_spec_pow_db(&spec, &mut sum_db);
                }
            }
            for b in 0..DF_HALF {
                out[b] = sum_db[b] as f32;
            }
        }
        self.fft_cache = cache;
    }

    pub fn gaussian_chunk(&mut self, kernel: &[f32], start: usize, end: usize, out: &mut [f32]) {
        let radius = (kernel.len() / 2).min((kernel.len() - 1) / 2);
        let mut ext: Vec<f32> = Vec::new();
        gaussian_range(&self.smooth, kernel, radius, start, end, out, &mut ext);
    }

    // ---- fused pair processing ----

    fn build_pair_cells(
        &self,
        cell_l: &[f32],
        cell_r: &[f32],
        az_deg: f32,
        sig_l: &mut [f32],
        sig_r: &mut [f32],
    ) {
        let nfft = self.room_nfft;
        sig_l.fill(0.0);
        sig_r.fill(0.0);
        let m = cell_l.len().min(nfft);
        sig_l[..m].copy_from_slice(&cell_l[..m]);
        let m2 = cell_r.len().min(nfft);
        sig_r[..m2].copy_from_slice(&cell_r[..m2]);
        if self.n_sec > 0 && !self.room_sector.is_empty() {
            let sec = room_sector_idx(az_deg, self.n_sec);
            let base = sec * 2 * nfft;
            for i in 0..nfft {
                sig_l[i] += self.room_sector[base + i];
                sig_r[i] += self.room_sector[base + nfft + i];
            }
        }
        if !self.room_custom.is_empty() {
            let take_left = circ_dist_deg(az_deg, self.fl_az) <= circ_dist_deg(az_deg, self.fr_az);
            let base = if take_left { 0 } else { 2 * nfft };
            for i in 0..nfft {
                sig_l[i] += self.room_custom[base + i];
                sig_r[i] += self.room_custom[base + nfft + i];
            }
        }
    }

    fn apply_lf(&self, sig: &mut [f32], ear: usize, scratch: &mut Vec<f32>) {
        if self.lf_inv_avg_b != 1.0 {
            let g = self.lf_inv_avg_b as f32;
            scale_f32_inplace(sig, g);
        }
        if self.lf_active {
            if self.lf_fb {
                sos_filtfilt_inplace(sig, &self.lf_hp, scratch);
            } else {
                sos_filter_inplace(sig, &self.lf_hp, None);
            }
            self.add_lf_sub(sig, ear);
        }
    }

    fn add_lf_sub(&self, sig: &mut [f32], ear: usize) {
        let base = ear * self.room_nfft.max(sig.len());
        let m = self.lf_sub.len().saturating_sub(base).min(sig.len());
        if m == 0 {
            return;
        }
        for (dst, &src) in sig.iter_mut().zip(&self.lf_sub[base..base + m]) {
            *dst += src;
        }
    }

    #[inline]
    fn cell_pair(&self, ei: usize, az: usize) -> [&[f32]; 2] {
        [0, 1].map(|ear| {
            let off = cell_offset(ei, az, ear);
            &self.grid[off..off + HRIR]
        })
    }

    /// Both ears' HRIR cells through level alignment and the LF high-pass
    /// (room excluded). Returns the active length per ear in `cell_lf`.
    fn filter_cells(&self, cells: [&[f32]; 2], sos_scratch: &mut Vec<f32>, cell_lf: &mut [Vec<f32>; 2]) -> [usize; 2] {
        let g_scale = self.lf_inv_avg_b as f32;
        if self.lf_active {
            return sos_filter_sparse_pair(cells, g_scale, self.room_nfft, &self.lf_hp, self.lf_fb, sos_scratch, cell_lf);
        }
        [0, 1].map(|ear| {
            let clen = cells[ear].len().min(self.room_nfft);
            cell_lf[ear].clear();
            cell_lf[ear].extend(cells[ear][..clen].iter().map(|&v| if g_scale == 1.0 { v } else { v * g_scale }));
            clen
        })
    }

    /// EQ convolution of one filtered cell. Writes the cell's post-EQ
    /// contribution into `full[..eff_len]` and returns `eff_len` (`<= crop`).
    fn convolve_cell_eq(
        &self,
        cell_lf: &[f32],
        eq_plans: &mut HashMap<usize, ConvPlan>,
        cache: &mut FftCache,
        full: &mut Vec<f32>,
    ) -> usize {
        let crop = self.crop;
        let take = cell_lf.len().min(crop);
        let conv_len = take + self.eq_fir.len().saturating_sub(1);
        let small_n = next_pow2(conv_len.max(1)).min(self.eq_n).max(2);
        if full.len() < small_n.max(crop) {
            full.resize(small_n.max(crop), 0.0);
        }
        let plan = Self::get_or_build_eq_plan(eq_plans, cache, &self.eq_fir, small_n);
        cache.convolve_real_c(&cell_lf[..take], plan, full);
        let eff_len = conv_len.min(crop);
        if !self.legacy.is_empty() {
            if eff_len < crop {
                full[eff_len..crop].fill(0.0);
            }
            legacy_eq_inplace(&mut full[..crop], &self.legacy);
            return crop;
        }
        eff_len
    }

    /// Upper bound on `|x * eq|`, close to the true peak: the 256x256 head is
    /// convolved directly, everything else is bounded by Cauchy-Schwarz.
    /// `x1`: L2 norm of the samples after the head `x0`.
    fn cell_eq_bound(&self, x0: &[f32], x1: f64) -> f64 {
        let mut acc = [0.0f32; 2 * HRIR];
        for (k, &e) in self.eq_fir.iter().take(HRIR).enumerate() {
            for (a, &v) in acc[k..].iter_mut().zip(x0) {
                *a += e * v;
            }
        }
        let norm = l2_norm(x0).hypot(x1);
        max_abs_f32(&acc) as f64 + x1 * self.eq_split_l2[0] + norm * self.eq_split_l2[1] + 1e-3 * norm * self.eq_l2
    }

    /// Peak over both ears of one direction using linearity decomposition.
    /// Ears that provably cannot exceed `floor` are skipped, so results are
    /// only meaningful above it.
    #[allow(clippy::too_many_arguments)]
    fn post_peak_pair_linear(
        &self,
        cells: [&[f32]; 2],
        az_deg: f32,
        floor: f32,
        norms: Option<&[f64]>,
        eq_plans: &mut HashMap<usize, ConvPlan>,
        cache: &mut FftCache,
        sos_scratch: &mut Vec<f32>,
        cell_lf: &mut [Vec<f32>; 2],
        full: &mut Vec<f32>,
    ) -> f32 {
        let group = self.linear_group_for_az(az_deg);
        let crop = self.crop;
        let room = |ear: usize| {
            self.room_eq_cache.as_ref().map(|rc| {
                let ch = group * 2 + ear;
                (&rc.sigs[ch], &rc.suffix_max[ch])
            })
        };
        // Cauchy-Schwarz: |x * eq + room| <= |x|_2 |eq|_2 + max|room|, with
        // headroom far above the f32 convolution error. NaN norms never skip.
        let hopeless = |ear: usize, cell_bound: f64, peak: f32| {
            let bound = cell_bound + room(ear).map_or(0.0, |(_, smax)| smax[0] as f64 * 1.001);
            self.legacy.is_empty() && bound < peak as f64
        };
        let norm_bound = |norm: f64| norm * self.eq_l2 * 1.001;
        if let Some(n) = norms {
            if hopeless(0, norm_bound(n[0]), floor) && hopeless(1, norm_bound(n[1]), floor) {
                return 0.0;
            }
        }
        #[cfg(all(target_arch = "wasm32", target_feature = "simd128"))]
        if let Some(ring) = self.df_soa.as_ref().and_then(|s| s.ring.as_ref()).filter(|_| self.lf_active) {
            // Same bound from the closed form, without running the filter.
            let mut body = [0.0f32; crate::ringdown::BODY];
            let mut coef = [0.0f32; 16];
            if (0..2).all(|ear| {
                let [_, tail] = ring.apply(cells[ear], self.lf_inv_avg_b as f32, &mut body, &mut coef[..ring.nb]);
                hopeless(ear, self.cell_eq_bound(&body[..HRIR], tail), floor)
            }) {
                return 0.0;
            }
        }
        let lens = self.filter_cells(cells, sos_scratch, cell_lf);
        let mut peak = 0.0f32;
        for ear in 0..2 {
            let x = &cell_lf[ear][..lens[ear]];
            let room = room(ear);
            let known = floor.max(peak);
            if hopeless(ear, norm_bound(l2_norm(x)), known) || hopeless(ear, self.cell_eq_bound(&x[..x.len().min(HRIR)], l2_norm(&x[x.len().min(HRIR)..])), known) {
                continue;
            }
            let eff_len = self.convolve_cell_eq(x, eq_plans, cache, full);
            if let Some((r_sig, smax)) = room {
                // Round eff_len up to 256-sample block boundary so suffix_max is exact!
                let block = eff_len.div_ceil(256).min(smax.len() - 1);
                let tail_start = (block * 256).min(crop);
                // Active prefix [0..eff_len]: add cell_eq + room_eq
                peak = peak.max(max_abs_add_f32(&full[..eff_len], &r_sig[..eff_len]));
                // Gap [eff_len..tail_start]: room_eq alone
                if eff_len < tail_start {
                    peak = peak.max(max_abs_f32(&r_sig[eff_len..tail_start]));
                }
                // Tail [tail_start..crop]: O(1) precomputed suffix max!
                peak = peak.max(smax[block]);
            } else {
                peak = peak.max(max_abs_f32(&full[..eff_len]));
            }
        }
        peak
    }

    /// js/ash-worker.js `postPeakBatch`: data layout per item `[az_deg, L(256), R(256)]`.
    pub fn post_peak_items(&mut self, data: &[f32], n_items: usize) -> f32 {
        self.ensure_room_eq();
        let stride = 1 + 2 * HRIR;
        if self.linear_group_count().is_some() {
            let mut cache = std::mem::take(&mut self.fft_cache);
            let mut eq_plans = std::mem::take(&mut self.eq_plans);
            let mut sos_scratch = std::mem::take(&mut self.sos_scratch);
            let mut cell_lf = std::mem::take(&mut self.cell_lf_buf);
            let mut full = std::mem::take(&mut self.full_scratch);
            let mut peak = 0.0f32;
            for it in 0..n_items {
                let base = it * stride;
                let az_deg = data[base];
                let cell_l = &data[base + 1..base + 1 + HRIR];
                let cell_r = &data[base + 1 + HRIR..base + 1 + 2 * HRIR];
                let p = self.post_peak_pair_linear(
                    [cell_l, cell_r],
                    az_deg,
                    peak,
                    None,
                    &mut eq_plans,
                    &mut cache,
                    &mut sos_scratch,
                    &mut cell_lf,
                    &mut full,
                );
                if p > peak {
                    peak = p;
                }
            }
            self.fft_cache = cache;
            self.eq_plans = eq_plans;
            self.sos_scratch = sos_scratch;
            self.cell_lf_buf = cell_lf;
            self.full_scratch = full;
            return peak;
        }
        // Fallback for degenerate dual-room case
        self.post_peak_items_fallback(data, n_items)
    }

    /// Zero-copy grid-resident post-peak scan: `dirs` is flat `[ei0, az_idx0, ...]`,
    /// reading HRIR cells directly from `self.grid` with no IPC HRIR payload.
    pub fn post_peak_grid_dirs(&mut self, dirs: &[i32], n_dirs: usize) -> f32 {
        self.ensure_room_eq();
        #[cfg(all(target_arch = "wasm32", target_feature = "simd128"))]
        self.ensure_ring();
        let mut cache = std::mem::take(&mut self.fft_cache);
        let mut eq_plans = std::mem::take(&mut self.eq_plans);
        let mut sos_scratch = std::mem::take(&mut self.sos_scratch);
        let mut cell_lf = std::mem::take(&mut self.cell_lf_buf);
        let mut full = std::mem::take(&mut self.full_scratch);
        let mut peak = 0.0f32;
        if self.linear_group_count().is_some() {
            // Loudest cells first, so the running peak rules out most others.
            let mut order: Vec<(f64, usize, usize)> = dirs[..n_dirs * 2]
                .chunks_exact(2)
                .map(|d| {
                    let (ei, az) = (d[0] as usize, d[1] as usize);
                    let [l, r] = self.cell_pair(ei, az).map(l2_norm);
                    (l.max(r), ei, az)
                })
                .collect();
            order.sort_by(|a, b| b.0.total_cmp(&a.0));
            for (_, ei, a_idx) in order {
                let p = self.post_peak_pair_linear(
                    self.cell_pair(ei, a_idx),
                    (a_idx * 5) as f32,
                    peak,
                    self.cell_norms.get((ei * AZIMS + a_idx) * 2..(ei * AZIMS + a_idx) * 2 + 2),
                    &mut eq_plans,
                    &mut cache,
                    &mut sos_scratch,
                    &mut cell_lf,
                    &mut full,
                );
                if p > peak {
                    peak = p;
                }
            }
        } else {
            let mut item = [0.0f32; 1 + 2 * HRIR];
            self.fft_cache = cache;
            self.eq_plans = eq_plans;
            self.sos_scratch = sos_scratch;
            self.cell_lf_buf = cell_lf;
            self.full_scratch = full;
            for d in 0..n_dirs {
                let ei = dirs[d * 2] as usize;
                let a_idx = dirs[d * 2 + 1] as usize;
                item[0] = (a_idx * 5) as f32;
                let off_l = cell_offset(ei, a_idx, 0);
                let off_r = cell_offset(ei, a_idx, 1);
                item[1..1 + HRIR].copy_from_slice(&self.grid[off_l..off_l + HRIR]);
                item[1 + HRIR..1 + 2 * HRIR].copy_from_slice(&self.grid[off_r..off_r + HRIR]);
                let p = self.post_peak_items_fallback(&item, 1);
                if p > peak {
                    peak = p;
                }
            }
            return peak;
        }
        self.fft_cache = cache;
        self.eq_plans = eq_plans;
        self.sos_scratch = sos_scratch;
        self.cell_lf_buf = cell_lf;
        self.full_scratch = full;
        peak
    }

    fn post_peak_items_fallback(&mut self, data: &[f32], n_items: usize) -> f32 {
        let mut cache = std::mem::take(&mut self.fft_cache);
        let nfft = self.room_nfft;
        let crop = self.crop;
        let full_n = self.eq_n;
        let plan = ConvPlan::build(&mut cache, &self.eq_fir, full_n);
        let mut sig_l = vec![0f32; nfft];
        let mut sig_r = vec![0f32; nfft];
        let mut full = vec![0f32; full_n.max(2)];
        let mut scratch = std::mem::take(&mut self.sos_scratch);
        let mut peak = 0.0f32;
        let stride = 1 + 2 * HRIR;
        for it in 0..n_items {
            let base = it * stride;
            let az_deg = data[base];
            let cell_l = &data[base + 1..base + 1 + HRIR];
            let cell_r = &data[base + 1 + HRIR..base + 1 + 2 * HRIR];
            self.build_pair_cells(cell_l, cell_r, az_deg, &mut sig_l, &mut sig_r);
            for ear in 0..2 {
                if ear == 0 {
                    self.apply_lf(&mut sig_l, 0, &mut scratch);
                } else {
                    self.apply_lf(&mut sig_r, 1, &mut scratch);
                }
                let sig = if ear == 0 { &sig_l } else { &sig_r };
                let take = crop.min(sig.len());
                cache.convolve_real_c(&sig[..take], &plan, &mut full);
                let seg_len = crop.min(full.len());
                if !self.legacy.is_empty() {
                    legacy_eq_inplace(&mut full[..seg_len], &self.legacy);
                }
                let p = max_abs_f32(&full[..seg_len]);
                if p > peak {
                    peak = p;
                }
            }
        }
        self.fft_cache = cache;
        self.sos_scratch = scratch;
        peak
    }

    /// Capture pairs (js/ash-synthesis.js captureDirs loop, worker-resident) using linearity decomposition.
    pub fn compute_pairs(
        &mut self,
        meta: &[f32],
        n_items: usize,
        export_scale: f64,
        out: &mut [f32],
    ) {
        self.ensure_room_eq();
        let crop = self.crop;
        let mut cache = std::mem::take(&mut self.fft_cache);
        let mut eq_plans = std::mem::take(&mut self.eq_plans);
        let mut sos_scratch = std::mem::take(&mut self.sos_scratch);
        let mut cell_lf = std::mem::take(&mut self.cell_lf_buf);
        let mut full = std::mem::take(&mut self.full_scratch);

        for it in 0..n_items {
            let ei = meta[it * 4] as usize;
            let az_deg = meta[it * 4 + 1];
            let in_post = meta[it * 4 + 2] != 0.0;
            let gain = (export_scale * meta[it * 4 + 3] as f64) as f32;
            if !in_post {
                let out_base = it * 2 * crop;
                out[out_base..out_base + 2 * crop].fill(0.0);
                continue;
            }
            let az = ((az_deg as i32) / 5).rem_euclid(AZIMS as i32) as usize;
            let group = self.linear_group_for_az(az_deg);
            let lens = self.filter_cells(self.cell_pair(ei, az), &mut sos_scratch, &mut cell_lf);
            for ear in 0..2 {
                let out_base = it * 2 * crop + ear * crop;
                let dst = &mut out[out_base..out_base + crop];
                if self.linear_group_count().is_some() {
                    let x = &cell_lf[ear][..lens[ear]];
                    let eff_len = self.convolve_cell_eq(x, &mut eq_plans, &mut cache, &mut full);
                    if let Some(ref rc) = self.room_eq_cache {
                        let r_sig = &rc.sigs[group * 2 + ear];
                        for i in 0..eff_len {
                            dst[i] = (full[i] + r_sig[i]) * gain;
                        }
                        for i in eff_len..crop {
                            dst[i] = r_sig[i] * gain;
                        }
                    } else {
                        for i in 0..eff_len {
                            dst[i] = full[i] * gain;
                        }
                        dst[eff_len..crop].fill(0.0);
                    }
                } else {
                    // Degenerate dual-room fallback
                    let mut sig_l = vec![0f32; self.room_nfft];
                    let mut sig_r = vec![0f32; self.room_nfft];
                    let off_l = cell_offset(ei, az, 0);
                    let off_r = cell_offset(ei, az, 1);
                    self.build_pair_cells(
                        &self.grid[off_l..off_l + HRIR],
                        &self.grid[off_r..off_r + HRIR],
                        az_deg,
                        &mut sig_l,
                        &mut sig_r,
                    );
                    let sig = if ear == 0 {
                        self.apply_lf(&mut sig_l, 0, &mut sos_scratch);
                        &sig_l
                    } else {
                        self.apply_lf(&mut sig_r, 1, &mut sos_scratch);
                        &sig_r
                    };
                    let full_n = self.eq_n;
                    if full.len() < full_n.max(crop) {
                        full.resize(full_n.max(crop), 0.0);
                    }
                    let plan = Self::get_or_build_eq_plan(&mut eq_plans, &mut cache, &self.eq_fir, full_n);
                    cache.convolve_real_c(&sig[..crop.min(sig.len())], plan, &mut full);
                    if !self.legacy.is_empty() {
                        legacy_eq_inplace(&mut full[..crop], &self.legacy);
                    }
                    for i in 0..crop {
                        dst[i] = full[i] * gain;
                    }
                }
            }
        }
        self.fft_cache = cache;
        self.eq_plans = eq_plans;
        self.sos_scratch = sos_scratch;
        self.cell_lf_buf = cell_lf;
        self.full_scratch = full;
    }
}

/// Whole-buffer reflective Gaussian smoothing via FFT convolution.
pub fn gaussian_fft(cache: &mut FftCache, data: &[f32], kernel: &[f32], radius: usize, out: &mut [f32]) {
    let mut ext: Vec<f32> = Vec::new();
    gaussian_ext(data, radius, &mut ext);
    let krev: Vec<f32> = kernel.iter().rev().copied().collect();
    let total = ext.len() + krev.len() - 1;
    let n = next_pow2(total.max(2));
    let plan = ConvPlan::build(cache, &krev, n);
    let mut full = vec![0f32; n];
    cache.convolve_real_c(&ext, &plan, &mut full);
    let off = 2 * radius;
    let take = data.len().min(out.len()).min(full.len().saturating_sub(off));
    out[..take].copy_from_slice(&full[off..off + take]);
}
