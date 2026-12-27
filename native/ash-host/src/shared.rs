//! Grid and room jobs on the main core's shared memory, run by the page and the
//! workers. The page fills a control block, then both sides claim jobs until
//! none are left. A job copies its input into its own core's memory and its
//! result straight into the engine's buffers.
//!
//! Control block, Int32: [0] batch counter the workers wait on, [1] size of the
//! shared memory in 64 KiB pages, then one slot per job kind: next job, job
//! count, jobs done, jobs failed, arguments; from each kind's flags on, one
//! word per job that is 1 once it is done.

use std::collections::HashMap;

use js_sys::{Atomics, Date, Float32Array, Float64Array, Int32Array, WebAssembly};
use wasm_bindgen::prelude::*;

use crate::core::Core;
use crate::js;

pub const CTL_WORDS: u32 = 144 + 256;
/// "Next job" of a slot without a batch.
const CLOSED: i32 = 1 << 30;
const ARGS: usize = 15;

#[derive(Clone, Copy, PartialEq)]
pub enum Kind {
    Room,
    Grid,
}

impl Kind {
    const ALL: [Kind; 2] = [Kind::Room, Kind::Grid];

    fn slot(self) -> u32 {
        match self {
            Kind::Room => 16,
            Kind::Grid => 48,
        }
    }

    fn flags(self) -> u32 {
        match self {
            Kind::Room => 80,
            Kind::Grid => 144,
        }
    }
}

/// Most room groups a batch can hold (the room flags end where the grid's start).
pub const MAX_ROOM_JOBS: usize = 64;

macro_rules! job_args {
    ($name:ident { $($field:ident),* }) => {
        #[derive(Clone, Copy)]
        pub struct $name { $(pub $field: u32),* }

        impl $name {
            pub fn words(&self) -> [i32; ARGS] {
                [$(self.$field as i32),*]
            }

            fn from_words(w: [i32; ARGS]) -> Self {
                let [$($field),*] = w;
                Self { $($field: $field as u32),* }
            }
        }
    };
}

job_args!(RoomArgs { src, src_len, n_fft, dst, spec, sample, sample_group, sums, fade, fade_len, fade_start, delay, sos, n_sec, fb });
job_args!(GridArgs { src, dirs, per_job, n_recv, ir_len, keep, lp, n_sec, dst, cells, stride, stats, hp, hp_sec, fb });

/// Named buffers in one core's memory, kept between batches.
#[derive(Default)]
pub struct Buffers(HashMap<&'static str, (u32, u32)>);

impl Buffers {
    pub fn get(&mut self, core: &Core, name: &'static str, bytes: u32) -> Result<u32, JsValue> {
        if let Some(&(ptr, held)) = self.0.get(name) {
            if held >= bytes {
                return Ok(ptr);
            }
            core.free_bytes(ptr, held)?;
            self.0.remove(name);
        }
        let ptr = core.alloc_bytes(bytes)?;
        self.0.insert(name, (ptr, bytes));
        Ok(ptr)
    }

    pub fn release(&mut self, core: &Core) {
        for (_, (ptr, bytes)) in self.0.drain() {
            let _ = core.free_bytes(ptr, bytes);
        }
    }
}

fn shared_f32(shared: &JsValue, ptr: u32, len: u32) -> Float32Array {
    Float32Array::new_with_byte_offset_and_length(shared, ptr, len)
}

fn shared_f64(shared: &JsValue, ptr: u32, len: u32) -> Float64Array {
    Float64Array::new_with_byte_offset_and_length(shared, ptr, len)
}

/// Filter room `g`: fade, delay and high-pass, its level sums and spectra.
fn room_job(core: &Core, own: &mut Buffers, shared: &JsValue, a: &RoomArgs, g: u32) -> Result<(), JsValue> {
    let n = a.n_fft;
    let len = a.src_len.min(n);
    let half = 4 * 32769;
    let pair = own.get(core, "pair", 8 * n)?;
    let fade = own.get(core, "fade", 8 * a.fade_len)?;
    let sos = own.get(core, "sos", 40 * a.n_sec)?;
    let out = own.get(core, "out", 24)?;
    let spec = if a.spec != 0 { own.get(core, "spec", 4 * half)? } else { 0 };
    let sample = if g == a.sample_group { own.get(core, "sample", 4 * n)? } else { 0 };
    let x = core.f32(pair, 2 * n);
    for ear in 0..2 {
        x.set(&shared_f32(shared, a.src + (2 * g + ear) * a.src_len * 4, len), ear * n);
    }
    // The buffer still holds the previous room.
    x.fill(0.0, len, n);
    x.fill(0.0, n + len, 2 * n);
    core.f64(fade, a.fade_len).set(&shared_f64(shared, a.fade, a.fade_len), 0);
    core.f64(sos, 5 * a.n_sec).set(&shared_f64(shared, a.sos, 5 * a.n_sec), 0);
    core.room_pair(pair, n, len, fade, a.fade_len, a.fade_start, a.delay as i32, sos, a.n_sec, a.fb as i32, spec, sample, out)?;
    shared_f32(shared, a.dst + g * 8 * n, 2 * n).set(&core.f32(pair, 2 * n), 0);
    if spec != 0 {
        shared_f32(shared, a.spec + g * 4 * half, half).set(&core.f32(spec, half), 0);
    }
    if sample != 0 {
        shared_f32(shared, a.sample, n).set(&core.f32(sample, n), 0);
    }
    shared_f64(shared, a.sums + g * 16, 2).set(&core.f64(out, 2), 0);
    Ok(())
}

/// Peak-align the measurements of block `j` into the grid, and filter their
/// cells if wanted.
fn grid_job(core: &Core, own: &mut Buffers, shared: &JsValue, a: &GridArgs, j: u32) -> Result<(), JsValue> {
    let from = j * a.per_job;
    let n = a.per_job.min(a.dirs - from);
    let per = a.n_recv * a.ir_len;
    let ir = own.get(core, "ir", 4 * a.per_job * per)?;
    let lp = own.get(core, "lp", 40 * a.n_sec)?;
    let out = own.get(core, "pairs", 4 * a.per_job * 512)?;
    core.f32(ir, n * per).set(&shared_f32(shared, a.src + 4 * from * per, n * per), 0);
    core.f64(lp, 5 * a.n_sec).set(&shared_f64(shared, a.lp, 5 * a.n_sec), 0);
    core.align_pairs(ir, n, a.n_recv, a.ir_len, a.keep, lp, a.n_sec, out)?;
    shared_f32(shared, a.dst + 4 * from * 512, n * 512).set(&core.f32(out, n * 512), 0);
    if a.cells == 0 {
        return Ok(());
    }
    let hp = own.get(core, "hp", 40 * a.hp_sec)?;
    let stats = own.get(core, "stats", 24 * a.per_job)?;
    let cells = own.get(core, "cells", 8 * a.per_job * a.stride)?;
    core.f64(hp, 5 * a.hp_sec).set(&shared_f64(shared, a.hp, 5 * a.hp_sec), 0);
    core.filter_pairs(out, 2 * n, hp, a.hp_sec, a.fb as i32, cells, stats)?;
    shared_f32(shared, a.cells + 8 * from * a.stride, 2 * n * a.stride).set(&core.f32(cells, 2 * n * a.stride), 0);
    shared_f32(shared, a.stats + 24 * from, 6 * n).set(&core.f32(stats, 6 * n), 0);
    Ok(())
}

/// Whether job `i` of the open batch of a kind is done.
pub fn is_done(ctl: &Int32Array, kind: Kind, i: u32) -> Result<bool, JsValue> {
    Ok(Atomics::load(ctl, kind.flags() + i)? != 0)
}

/// Claim and run jobs until every slot is empty, calling `between` after each.
/// The next batch may open, and the memory may have grown, between any two
/// claims.
pub fn run_jobs(core: &Core, own: &mut Buffers, memory: &WebAssembly::Memory, ctl: &Int32Array, between: &mut dyn FnMut()) -> Result<(), JsValue> {
    for kind in Kind::ALL {
        loop {
            let i = Atomics::add(ctl, kind.slot(), 1)?;
            if i >= Atomics::load(ctl, kind.slot() + 1)? {
                break;
            }
            // Growing by nothing refreshes a buffer object from before a growth.
            if js::num(&memory.buffer(), "byteLength") < ctl.get_index(1) as f64 * 65536.0 {
                memory.grow(0);
            }
            let shared = memory.buffer();
            let words = std::array::from_fn(|k| ctl.get_index(kind.slot() + 4 + k as u32));
            let done = match kind {
                Kind::Room => room_job(core, own, &shared, &RoomArgs::from_words(words), i as u32),
                Kind::Grid => grid_job(core, own, &shared, &GridArgs::from_words(words), i as u32),
            };
            if let Err(e) = done {
                js::log_error(&format!("ASH shared job failed: {}", js::message(&e)));
                Atomics::add(ctl, kind.slot() + 3, 1)?;
            }
            Atomics::store(ctl, kind.flags() + i as u32, 1)?;
            Atomics::add(ctl, kind.slot() + 2, 1)?;
            between();
        }
    }
    Ok(())
}

/// Allocate the control block in `core`, with every slot closed.
pub fn open_ctl(core: &Core) -> Result<u32, JsValue> {
    let ptr = core.alloc_bytes(CTL_WORDS * 4)?;
    let ctl = core.i32(ptr, CTL_WORDS);
    ctl.fill(0, 0, CTL_WORDS);
    for kind in Kind::ALL {
        ctl.set_index(kind.slot(), CLOSED);
    }
    Ok(ptr)
}

/// Hand out `count` jobs of a kind; `finish_jobs` completes them.
pub fn post_jobs(ctl: &Int32Array, kind: Kind, words: [i32; ARGS], count: u32, pages: u32) -> Result<(), JsValue> {
    for (i, &w) in words.iter().enumerate() {
        ctl.set_index(kind.slot() + 4 + i as u32, w);
    }
    ctl.set_index(1, pages as i32);
    ctl.set_index(kind.slot() + 3, 0);
    ctl.fill(0, kind.flags(), kind.flags() + count);
    Atomics::store(ctl, kind.slot() + 2, 0)?;
    Atomics::store(ctl, kind.slot() + 1, count as i32)?;
    Atomics::store(ctl, kind.slot(), 0)?; // open for claims from here on
    Atomics::add(ctl, 0, 1)?;
    Atomics::notify(ctl, 0)?;
    Ok(())
}

/// After the page has worked through the open slots, wait for the workers
/// without returning to the event loop: at most one job's length. Calls
/// `between` while waiting and once all are done.
pub fn finish_jobs(ctl: &Int32Array, between: &mut dyn FnMut()) -> Result<(), JsValue> {
    let limit = Date::now() + 2000.0;
    for kind in Kind::ALL {
        if ctl.get_index(kind.slot() + 1) == 0 {
            continue;
        }
        while Atomics::load(ctl, kind.slot() + 2)? < ctl.get_index(kind.slot() + 1) {
            between();
            if Date::now() > limit {
                return Err(js::error("ASH shared jobs timed out"));
            }
        }
        Atomics::store(ctl, kind.slot(), CLOSED)?;
        ctl.set_index(kind.slot() + 1, 0);
        if ctl.get_index(kind.slot() + 3) != 0 {
            return Err(js::error("ASH shared job failed"));
        }
    }
    between();
    Ok(())
}

/// The module with its memory declared shared (maximum 4 GiB), so workers can
/// read and write the main core's buffers. Only the main thread runs code on
/// them. Given the start of the module, up to its memory section at least: the
/// new start, and where the rest of the module goes on. None without a memory
/// section.
pub fn shared_memory_start(src: &[u8]) -> Option<(Vec<u8>, usize)> {
    fn uleb(src: &[u8], at: &mut usize) -> Option<usize> {
        let (mut v, mut shift) = (0usize, 0);
        loop {
            let b = *src.get(*at)?;
            *at += 1;
            v |= ((b & 127) as usize) << shift;
            shift += 7;
            if b & 128 == 0 {
                return Some(v);
            }
        }
    }
    fn push_uleb(out: &mut Vec<u8>, mut v: usize) {
        loop {
            let more = v > 127;
            out.push((v & 127) as u8 | if more { 128 } else { 0 });
            v >>= 7;
            if !more {
                return;
            }
        }
    }
    let mut at = 8;
    while at < src.len() {
        let start = at;
        let id = src[at];
        at += 1;
        let size = uleb(src, &mut at)?;
        let end = at.checked_add(size).filter(|&e| e <= src.len())?;
        if id == 5 {
            at += 2; // one memory, flags
            let initial = uleb(src, &mut at)?;
            let mut section = vec![1u8, 3]; // one memory: shared, with a maximum
            push_uleb(&mut section, initial);
            push_uleb(&mut section, 65536);
            let mut out = src[..start].to_vec();
            out.push(5);
            push_uleb(&mut out, section.len());
            out.extend_from_slice(&section);
            return Some((out, end));
        }
        at = end;
    }
    None
}

#[cfg(test)]
mod tests {
    use super::shared_memory_start;

    #[test]
    fn memory_section_is_declared_shared_with_a_maximum() {
        let header = [0, 97, 115, 109, 1, 0, 0, 0];
        // type section (empty), memory section (one, no maximum, 17 pages), then data.
        let mut module = header.to_vec();
        module.extend([1, 1, 0, 5, 3, 1, 0, 17, 11, 1, 0]);
        let mut want = header.to_vec();
        want.extend([1, 1, 0, 5, 6, 1, 3, 17, 128, 128, 4]);
        assert_eq!(shared_memory_start(&module), Some((want, module.len() - 3)));
    }

    #[test]
    fn module_without_memory_is_refused() {
        assert!(shared_memory_start(&[0, 97, 115, 109, 1, 0, 0, 0, 1, 1, 0]).is_none());
    }
}
