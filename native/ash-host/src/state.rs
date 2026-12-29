//! Main-thread state of the host: the engine instance and what it holds.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use js_sys::{Function, Int32Array};
use wasm_bindgen::prelude::*;

use crate::core::Core;
use crate::gpu;
use crate::grid::GridCache;
use crate::js;
use crate::room::RoomHeld;
use crate::shared::{self, Buffers, MAX_ROOM_JOBS};
use crate::synth::{Edits, Prepared};

/// Calls back into the page (dataset loading and UI, still JS).
#[derive(Clone)]
pub struct Hooks {
    pub ensure_sofa_ir: Function,
    pub ensure_room_sectors: Function,
    pub resample: Function,
    pub fetch_npy: Function,
    pub forget_npy: Function,
    pub warn: Function,
}

impl Hooks {
    pub fn new(o: &JsValue) -> Result<Hooks, JsValue> {
        let f = |k: &str| js::get(o, k).dyn_into::<Function>().map_err(|_| js::error(format!("missing hook {k}")));
        Ok(Hooks {
            ensure_sofa_ir: f("ensureSofaIr")?,
            ensure_room_sectors: f("ensureRoomSectors")?,
            resample: f("resample")?,
            fetch_npy: f("fetchNpy")?,
            forget_npy: f("forgetNpy")?,
            warn: f("warn")?,
        })
    }
}

#[derive(Default)]
pub struct Host {
    pub core: Option<Core>,
    /// The compiled module, shared with the workers.
    pub module: JsValue,
    pub hooks: Option<Hooks>,
    pub worker_url: String,
    /// Shared-memory control block (0 = none) and whether a batch failed.
    pub ctl: u32,
    pub shared_broken: bool,
    /// Copies of loaded datasets in the core's memory: (dataset, ptr, bytes).
    sources: HashMap<&'static str, (JsValue, u32, u32)>,
    /// The page's job buffers.
    pub own: Buffers,
    /// Buffers kept until their key changes: (key, ptr, bytes).
    kept: HashMap<&'static str, (Vec<JsValue>, u32, u32)>,
    // What the engine of the core currently holds.
    pub grid_cache: Option<GridCache>,
    /// The last grid after a release, apart from the core (4 MB): the next generation
    /// need not read and decode the listener again (40 MB, at times with 128 more).
    spare_grid: Option<GridCache>,
    pub held_grid: JsValue,
    /// Counts the grids put into the engine; keys what the GPU holds of them.
    pub grid_revision: u32,
    pub held_room: Option<Rc<RoomHeld>>,
    pub fade: Option<(String, Rc<Vec<f64>>)>,
    /// What EQ, target and gain edits of the last generation reuse.
    pub edits: Edits,
    pub prepared: Option<Rc<Prepared>>,
    // Independent of the core.
    pub ctf_ref_all: Option<Rc<Vec<f64>>>,
    pub taps: HashMap<(u32, u32), Rc<Vec<f32>>>,
}

thread_local! {
    static HOST: RefCell<Host> = RefCell::new(Host::default());
}

/// Borrow the state. `f` must not call anything that re-enters the host.
pub fn with<R>(f: impl FnOnce(&mut Host) -> R) -> R {
    HOST.with(|h| f(&mut h.borrow_mut()))
}

pub fn core() -> Result<Core, JsValue> {
    with(|h| h.core.clone()).ok_or_else(|| js::error("ASH WASM core unavailable (ash-core required)"))
}

pub fn hooks() -> Result<Hooks, JsValue> {
    with(|h| h.hooks.clone()).ok_or_else(|| js::error("ASH host is not configured"))
}

pub fn set_core(exports: JsValue, module: JsValue) -> Result<(), JsValue> {
    let core = Core::new(exports)?;
    with(|h| {
        if h.core.as_ref().is_some_and(|old| !js::same(old.exports(), core.exports())) {
            // Everything that pointed into the old instance's memory is gone.
            h.ctl = 0;
            h.shared_broken = false;
            h.sources.clear();
            h.own = Buffers::default();
            h.kept.clear();
            h.drop_reuse();
            gpu::reset_caches();
        }
        h.core = Some(core);
        h.module = module;
    });
    Ok(())
}

/// Whether this page can share a wasm memory with its workers.
pub fn can_share() -> bool {
    let global = js_sys::global();
    js::flag(&global, "crossOriginIsolated")
        && js::get(&global, "SharedArrayBuffer").is_function()
        && js::get(&js::get(&global, "Atomics"), "waitAsync").is_function()
}

/// Address of the control block in the core's memory, 0 if the page cannot
/// share it.
pub fn shared_control() -> Result<u32, JsValue> {
    let Some(core) = with(|h| h.core.clone()) else { return Ok(0) };
    if with(|h| h.shared_broken) || !can_share() || !core.buffer().is_instance_of::<js_sys::SharedArrayBuffer>() {
        return Ok(0);
    }
    with(|h| {
        if h.ctl == 0 {
            h.ctl = shared::open_ctl(&core)?;
        }
        Ok(h.ctl)
    })
}

/// The engine holds `grid` (the dataset's flat grid) from now on.
pub fn set_held_grid(grid: JsValue) {
    with(|h| {
        h.held_grid = grid;
        h.grid_revision += 1;
    });
}

pub fn ctl_view(core: &Core, ctl: u32) -> Int32Array {
    core.i32(ctl, shared::CTL_WORDS)
}

impl Host {
    /// Forget what edits reuse; the prepared engine stays.
    pub fn drop_edits(&mut self) {
        self.edits = Edits::default();
        if let Some(core) = &self.core {
            let _ = core.engine_release_inputs();
        }
    }

    /// Forget the results of the last generation, so the next one rebuilds.
    pub fn drop_reuse(&mut self) {
        self.prepared = None;
        self.drop_edits();
        self.grid_cache = None;
        self.spare_grid = None;
        self.held_grid = JsValue::UNDEFINED;
        self.held_room = None;
    }

    /// Free what is only kept to make the next generation fast, but for the grid.
    pub fn release(&mut self) {
        let mut spare = self.grid_cache.take().or_else(|| self.spare_grid.take());
        if let Some(grid) = &mut spare {
            let flat = &grid.built.flat;
            if flat.buffer().is_instance_of::<js_sys::SharedArrayBuffer>() {
                grid.built.flat = flat.slice(0, flat.length()); // a view of the engine's
            }
        }
        self.drop_reuse();
        self.spare_grid = spare;
        self.fade = None;
        let Some(core) = self.core.clone() else { return };
        for (_, (_, ptr, bytes)) in self.sources.drain() {
            let _ = core.free_bytes(ptr, bytes);
        }
        self.own.release(&core);
        for (_, (_, ptr, bytes)) in self.kept.drain() {
            let _ = core.free_bytes(ptr, bytes);
        }
    }

    /// Use the grid kept over a release.
    pub fn restore_grid(&mut self) {
        if self.grid_cache.is_none() {
            self.grid_cache = self.spare_grid.take();
        }
    }

    pub fn drop_spare_grid(&mut self) {
        self.spare_grid = None;
    }

    /// `chunks` back to back as f32 in the core's memory, kept for as long as
    /// `dataset` stays the same object.
    pub fn source(&mut self, core: &Core, name: &'static str, dataset: &JsValue, chunks: &[JsValue]) -> Result<u32, JsValue> {
        if let Some((held, ptr, bytes)) = self.sources.get(name) {
            if js::same(held, dataset) {
                return Ok(*ptr);
            }
            core.free_bytes(*ptr, *bytes)?;
            self.sources.remove(name);
        }
        let bytes = 4 * chunks.iter().map(js::len).sum::<u32>();
        let ptr = core.alloc_bytes(bytes)?;
        let mut at = ptr;
        for c in chunks {
            core.f32(at, js::len(c)).set(c, 0);
            at += 4 * js::len(c);
        }
        self.sources.insert(name, (dataset.clone(), ptr, bytes));
        Ok(ptr)
    }

    /// The room's sectors in the core's memory, 0 if the room needs the message
    /// path.
    pub fn room_source(&mut self, core: &Core, room: &JsValue) -> Result<u32, JsValue> {
        if !js::present(room) {
            return Ok(0);
        }
        let sectors = js::get(room, "sectors");
        let fs = js::get(room, "fs");
        if !js::present(&sectors) || (fs.is_truthy() && fs.as_f64() != Some(44100.0)) {
            return Ok(0);
        }
        let n = js::len(&sectors) as usize;
        if n == 0 || n > MAX_ROOM_JOBS {
            return Ok(0);
        }
        let mut chunks = Vec::with_capacity(2 * n);
        let len = js::len(&js::at(&js::at(&sectors, 0), 0));
        for g in 0..n as u32 {
            let pair = js::at(&sectors, g);
            if js::len(&pair) != 2 || (0..2).any(|c| js::len(&js::at(&pair, c)) != len) {
                return Ok(0);
            }
            chunks.extend((0..2).map(|c| js::at(&pair, c)));
        }
        self.source(core, "room", &sectors, &chunks)
    }

    /// The listener's measurements in the core's memory, 0 unless they are f32.
    pub fn grid_source(&mut self, core: &Core, sofa: &JsValue) -> Result<u32, JsValue> {
        let ir = js::get(sofa, "irFlat");
        if !ir.is_instance_of::<js_sys::Float32Array>() {
            return Ok(0);
        }
        self.source(core, "grid", &ir, std::slice::from_ref(&ir))
    }

    /// `bytes` of the core's memory kept until `key` changes (element by
    /// element); `fill` writes the zeroed memory.
    pub fn keep(&mut self, core: &Core, name: &'static str, key: Vec<JsValue>, bytes: u32, fill: impl FnOnce(u32)) -> Result<u32, JsValue> {
        if let Some((held, ptr, size)) = self.kept.get(name) {
            if key.iter().enumerate().all(|(i, k)| held.get(i) == Some(k)) {
                return Ok(*ptr);
            }
            core.free_bytes(*ptr, *size)?;
            self.kept.remove(name);
        }
        let ptr = core.alloc_bytes(bytes)?;
        fill(ptr);
        self.kept.insert(name, (key, ptr, bytes));
        Ok(ptr)
    }
}

/// Copy freshly loaded datasets ahead of the next generation.
pub fn stage_sources(room: &JsValue, sofa: &JsValue) -> Result<(), JsValue> {
    if shared_control()? == 0 {
        return Ok(());
    }
    let core = core()?;
    with(|h| {
        h.room_source(&core, room)?;
        if js::present(sofa) && js::flag(sofa, "ashPreprocessed") {
            h.grid_source(&core, sofa)?;
        }
        Ok(())
    })
}

/// Let go of the core, and of all that points into its memory. The page makes a
/// fresh one when it needs it. Workers know only the memory they started with, so
/// they end too; false, with nothing changed, while one works.
pub fn forget_core() -> bool {
    if crate::pool::busy() {
        return false;
    }
    crate::pool::terminate_all();
    with(|h| {
        h.release();
        h.core = None;
        h.module = JsValue::UNDEFINED;
        h.ctl = 0;
        h.shared_broken = false;
        h.own = Buffers::default();
    });
    gpu::reset_caches();
    true
}
