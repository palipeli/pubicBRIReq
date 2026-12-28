//! WebGPU for the two diffuse-field averages: the integrated calibration of a
//! generation (`synth.rs`) and the grid EQ of raw SOFA listeners (`grid.rs`).
//! An optional accelerator: a missing feature, a validation error or a lost
//! device leaves the ash-core WASM workers in charge. Port of js/ash-webgpu.js.
//!
//! Calibration: each of the engine's cells (native/ash-core/src/engine.rs) is
//! 256 samples plus the amplitudes of a few fixed decaying modes. Pass 1 does
//! the zero-pruned 65536-point real FFT (k = 256 q + r: one 256-point FFT per
//! r), adds the modes' spectra and the base (room and sub), and sums dB per
//! elevation; pass 2 averages. The grid average is the same without modes and
//! base. A workgroup needs the bins of one r, so spectra are kept in rows of
//! equal k mod 256 on the GPU: bin k is at (k mod 256) * 129 + floor(k / 256).

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::f64::consts::PI;
use std::rc::Rc;

use js_sys::{Array, ArrayBuffer, Float32Array, Math, Promise, Uint32Array, Uint8Array};
use wasm_bindgen::prelude::*;
use wasm_bindgen_futures::{future_to_promise, spawn_local, JsFuture};
use web_sys::MessageChannel;

use crate::core::Core;
use crate::js;
use crate::room::{Hp, RoomHeld};
use crate::synth::{AZIMS, DF_HALF, HRIR};

const N: u32 = 65536;
const H: u32 = DF_HALF as u32;
/// Length of a spectrum in rows.
const ROWS: u32 = 256 * 129;

const MAP_READ: u32 = 1;
const MAP_WRITE: u32 = 2;
const COPY_SRC: u32 = 4;
const COPY_DST: u32 = 8;
const UNIFORM: u32 = 64;
const STORAGE: u32 = 128;
const MAP_MODE_READ: u32 = 1;
const MAP_MODE_WRITE: u32 = 2;

#[wasm_bindgen]
extern "C" {
    #[derive(Clone)]
    type GpuDevice;
    #[wasm_bindgen(method, getter)]
    fn queue(this: &GpuDevice) -> GpuQueue;
    #[wasm_bindgen(method, getter)]
    fn lost(this: &GpuDevice) -> Promise;
    #[wasm_bindgen(method, catch, js_name = createBuffer)]
    fn create_buffer(this: &GpuDevice, descriptor: &JsValue) -> Result<GpuBuffer, JsValue>;
    #[wasm_bindgen(method, catch, js_name = createShaderModule)]
    fn create_shader_module(this: &GpuDevice, descriptor: &JsValue) -> Result<JsValue, JsValue>;
    #[wasm_bindgen(method, js_name = createComputePipelineAsync)]
    fn create_compute_pipeline_async(this: &GpuDevice, descriptor: &JsValue) -> Promise;
    #[wasm_bindgen(method, catch, js_name = createBindGroup)]
    fn create_bind_group(this: &GpuDevice, descriptor: &JsValue) -> Result<JsValue, JsValue>;
    #[wasm_bindgen(method, js_name = createCommandEncoder)]
    fn create_command_encoder(this: &GpuDevice) -> GpuEncoder;
    #[wasm_bindgen(method, js_name = pushErrorScope)]
    fn push_error_scope(this: &GpuDevice, filter: &str);
    #[wasm_bindgen(method, js_name = popErrorScope)]
    fn pop_error_scope(this: &GpuDevice) -> Promise;

    type GpuQueue;
    #[wasm_bindgen(method)]
    fn submit(this: &GpuQueue, buffers: &Array);
    #[wasm_bindgen(method, catch, js_name = writeBuffer)]
    fn write_buffer(this: &GpuQueue, buffer: &GpuBuffer, offset: u32, data: &JsValue) -> Result<(), JsValue>;

    #[derive(Clone)]
    type GpuBuffer;
    #[wasm_bindgen(method, getter)]
    fn size(this: &GpuBuffer) -> f64;
    #[wasm_bindgen(method, js_name = mapAsync)]
    fn map_async(this: &GpuBuffer, mode: u32) -> Promise;
    #[wasm_bindgen(method, catch, js_name = getMappedRange)]
    fn get_mapped_range(this: &GpuBuffer) -> Result<ArrayBuffer, JsValue>;
    #[wasm_bindgen(method)]
    fn unmap(this: &GpuBuffer);
    #[wasm_bindgen(method)]
    fn destroy(this: &GpuBuffer);

    type GpuEncoder;
    #[wasm_bindgen(method, js_name = beginComputePass)]
    fn begin_compute_pass(this: &GpuEncoder) -> GpuPass;
    #[wasm_bindgen(method, catch, js_name = copyBufferToBuffer)]
    fn copy_buffer_to_buffer(this: &GpuEncoder, src: &GpuBuffer, src_offset: u32, dst: &GpuBuffer, dst_offset: u32, size: u32) -> Result<(), JsValue>;
    #[wasm_bindgen(method)]
    fn finish(this: &GpuEncoder) -> JsValue;

    type GpuPass;
    #[wasm_bindgen(method, js_name = setPipeline)]
    fn set_pipeline(this: &GpuPass, pipeline: &JsValue);
    #[wasm_bindgen(method, js_name = setBindGroup)]
    fn set_bind_group(this: &GpuPass, index: u32, group: &JsValue);
    #[wasm_bindgen(method, js_name = dispatchWorkgroups)]
    fn dispatch_workgroups(this: &GpuPass, x: u32, y: u32);
    #[wasm_bindgen(method)]
    fn end(this: &GpuPass);

    #[wasm_bindgen(js_namespace = performance, js_name = now)]
    fn now() -> f64;
}

const UNIFORM_WGSL: &str = "
struct U { roomGain: f32, elevs: u32, hasRoom: u32, hasSub: u32, cellGain: f32 };
@group(0) @binding(0) var<uniform> u: U;";

/// `$EARS` is replaced by the two per-ear blocks (`SPECTRUM_EAR`).
const SPECTRUM_WGSL: &str = "$UNIFORM
@group(0) @binding(1) var<storage, read> y: array<f32>;
@group(0) @binding(2) var<storage, read> tw: array<vec2f>;
@group(0) @binding(3) var<storage, read> modes: array<vec2f>;
@group(0) @binding(4) var<storage, read> base: array<vec2f>;
@group(0) @binding(5) var<storage, read> group: array<u32>;
@group(0) @binding(6) var<storage, read_write> sums: array<f32>;
const R = $Ru;
const NB = $NBu;
var<workgroup> A: array<vec2f, 256>;
var<workgroup> B: array<vec2f, 256>;
fn cmul(a: vec2f, b: vec2f) -> vec2f { return vec2f(a.x * b.x - a.y * b.y, a.x * b.y + a.y * b.x); }
fn fft4(v: ptr<function, array<vec2f, 4>>) {
  let a = (*v)[0] + (*v)[2]; let b = (*v)[0] - (*v)[2];
  let c = (*v)[1] + (*v)[3]; let d = (*v)[1] - (*v)[3];
  let e = vec2f(d.y, -d.x);
  (*v)[0] = a + c; (*v)[1] = b + e; (*v)[2] = a - c; (*v)[3] = b - e;
}
@compute @workgroup_size(64)
fn main(@builtin(local_invocation_id) l: vec3u, @builtin(workgroup_id) w: vec3u) {
  let j = l.x; let r = w.x; let ei = w.y;
  var t0: array<vec2f, 4>; var t1: array<vec2f, 4>; var t2: array<vec2f, 4>; var t3: array<vec2f, 4>;
  var bin: array<u32, 4>; var cj: array<f32, 4>;
  var mode: array<array<vec2f, $MODES>, 4>;
  for (var i = 0u; i < 4u; i++) {
    t0[i] = tw[((j + 64u * i) * r) & 65535u];
    t1[i] = tw[(i * (j % 4u) * 4096u) & 65535u];
    t2[i] = tw[(i * (j % 16u) * 1024u) & 65535u];
    t3[i] = tw[(i * j * 256u) & 65535u];
    let k = 256u * (j + 64u * i) + r;
    let n = select(k, 65536u - k, k > 32768u);
    bin[i] = (n % 256u) * 129u + n / 256u;
    cj[i] = select(1.0, -1.0, k > 32768u);
    for (var b = 0u; b < NB; b++) { mode[i][b] = modes[b * $ROWSu + bin[i]] * vec2f(1.0, cj[i]); }
  }
  let o1 = (j / 4u) * 16u + j % 4u;
  let o2 = (j / 16u) * 64u + j % 16u;
  var acc: array<f32, 4>;
  var rm: array<array<vec2f, 4>, 2>;
  var cur = 0xffffffffu;
  let hasBase = u.hasRoom + u.hasSub > 0u;
  for (var az = 0u; az < $NAZu; az++) {
    if (hasBase && group[az] != cur) {
      cur = group[az];
      for (var e = 0u; e < 2u; e++) {
        for (var i = 0u; i < 4u; i++) {
          rm[e][i] = base[(cur * 2u + e) * $ROWSu + bin[i]] * vec2f(1.0, cj[i]);
        }
      }
    }
    // Alternate scratch arrays between ears. The next FFT writes to the
    // other array, so its first barrier also protects the final read here.
$EARS
  }
  for (var i = 0u; i < 4u; i++) {
    if (cj[i] > 0.0 || (r != 0u && r != 128u)) { sums[ei * $ROWSu + bin[i]] = acc[i]; }
  }
}";

const SPECTRUM_EAR: &str = "    {
      let e = $EARu;
      let at = ((ei * $NAZu + az) * 2u + e) * R;
      var v: array<vec2f, 4>;
      for (var i = 0u; i < 4u; i++) { v[i] = t0[i] * y[at + j + 64u * i]; }
      fft4(&v);
      for (var i = 0u; i < 4u; i++) { $FIRST[j * 4u + i] = v[i]; }
      workgroupBarrier();
      for (var i = 0u; i < 4u; i++) { v[i] = cmul($FIRST[j + 64u * i], t1[i]); }
      fft4(&v);
      for (var i = 0u; i < 4u; i++) { $SECOND[o1 + 4u * i] = v[i]; }
      workgroupBarrier();
      for (var i = 0u; i < 4u; i++) { v[i] = cmul($SECOND[j + 64u * i], t2[i]); }
      fft4(&v);
      for (var i = 0u; i < 4u; i++) { $FIRST[o2 + 16u * i] = v[i]; }
      workgroupBarrier();
      for (var i = 0u; i < 4u; i++) { v[i] = cmul($FIRST[j + 64u * i], t3[i]); }
      fft4(&v);
      var tail: array<f32, $MODES>;
      for (var b = 0u; b < NB; b++) { tail[b] = y[at + 256u + b]; }
      for (var i = 0u; i < 4u; i++) {
        var s = v[i];
        for (var b = 0u; b < NB; b++) { s += tail[b] * mode[i][b]; }
        s *= u.cellGain;
        if (hasBase) { s += rm[e][i]; }
        acc[i] += 3.010299956639812 * log2(max(dot(s, s), 1e-24));
      }
    }";

const AVERAGE_WGSL: &str = "$UNIFORM
@group(0) @binding(1) var<storage, read> sums: array<f32>;
@group(0) @binding(2) var<storage, read_write> avg: array<f32>;
@compute @workgroup_size(64) fn main(@builtin(global_invocation_id) id: vec3u) {
  let k = (id.x % 129u) * 256u + id.x / 129u;
  if (id.x >= $ROWSu || k >= $Hu) { return; }
  var s = 0.0;
  for (var e = 0u; e < u.elevs; e++) { s += sums[e * $ROWSu + id.x] / 144.0; }
  avg[k] = s / f32(u.elevs);
}";

/// Room (x: bin, y: group * 2 + ear) times its gain plus the sub, in rows.
const BASE_WGSL: &str = "$UNIFORM
@group(0) @binding(1) var<storage, read> room: array<vec2f>;
@group(0) @binding(2) var<storage, read> sub: array<vec2f>;
@group(0) @binding(3) var<storage, read_write> base: array<vec2f>;
@compute @workgroup_size(64) fn main(@builtin(global_invocation_id) id: vec3u) {
  let k = (id.x % 129u) * 256u + id.x / 129u;
  if (id.x >= $ROWSu || k >= $Hu) { return; }
  var b = vec2f(0.0);
  if (u.hasRoom == 1u) { b = room[id.y * $Hu + k] * u.roomGain; }
  if (u.hasSub == 1u) { b += sub[(id.y % 2u) * $Hu + k]; }
  base[id.y * $ROWSu + id.x] = b;
}";

/// Four HRIRs per invocation. Each column holds four filtered samples (the
/// last column holds the four tail coefficients).
const FILTER_WGSL: &str = "
@group(0) @binding(0) var<storage, read> grid: array<f32>;
@group(0) @binding(1) var<storage, read> matrix: array<vec4f>;
@group(0) @binding(2) var<storage, read_write> cells: array<vec4f>;
@compute @workgroup_size(65)
fn main(@builtin(local_invocation_index) j: u32, @builtin(workgroup_id) w: vec3u) {
  let row = 4u * w.x;
  var a = vec4f(0.0); var b = vec4f(0.0); var c = vec4f(0.0); var d = vec4f(0.0);
  for (var k = 0u; k < 256u; k++) {
    let v = matrix[k * 65u + j];
    let x = row * 256u + k;
    a += grid[x] * v;
    b += grid[x + 256u] * v;
    c += grid[x + 512u] * v;
    d += grid[x + 768u] * v;
  }
  cells[row * 65u + j] = a;
  cells[(row + 1u) * 65u + j] = b;
  cells[(row + 2u) * 65u + j] = c;
  cells[(row + 3u) * 65u + j] = d;
}";

fn shader(template: &str, nb: u32) -> String {
    template
        .replace("$UNIFORM", UNIFORM_WGSL)
        .replace("$ROWS", &ROWS.to_string())
        .replace("$MODES", &nb.max(1).to_string())
        .replace("$NAZ", &AZIMS.to_string())
        .replace("$NB", &nb.to_string())
        .replace("$R", &(HRIR + nb).to_string())
        .replace("$H", &H.to_string())
}

fn spectrum_shader(nb: u32) -> String {
    let ears: Vec<String> = [("0", "A", "B"), ("1", "B", "A")]
        .iter()
        .map(|(ear, first, second)| SPECTRUM_EAR.replace("$EAR", ear).replace("$FIRST", first).replace("$SECOND", second))
        .collect();
    shader(&SPECTRUM_WGSL.replace("$EARS", &ears.join("\n")), nb)
}

#[derive(Clone)]
enum Key {
    Text(String),
    Number(u32),
    Room(Rc<RoomHeld>),
}

impl PartialEq for Key {
    fn eq(&self, other: &Key) -> bool {
        match (self, other) {
            (Key::Text(a), Key::Text(b)) => a == b,
            (Key::Number(a), Key::Number(b)) => a == b,
            (Key::Room(a), Key::Room(b)) => Rc::ptr_eq(a, b),
            _ => false,
        }
    }
}

/// Upload memory that stays mapped between generations; `queue.writeBuffer`
/// takes about twice as long at this size.
struct Staging {
    buffer: GpuBuffer,
    size: u32,
    mapped: RefCell<Promise>,
    ready: Rc<Cell<bool>>,
    range: RefCell<Option<ArrayBuffer>>,
    used: Cell<u32>,
    /// (from, target, offset, size) of the next submission.
    copies: RefCell<Vec<(u32, GpuBuffer, u32, u32)>>,
}

impl Staging {
    fn range(&self) -> Result<ArrayBuffer, JsValue> {
        if let Some(range) = self.range.borrow().as_ref() {
            return Ok(range.clone());
        }
        let range = self.buffer.get_mapped_range()?;
        *self.range.borrow_mut() = Some(range.clone());
        Ok(range)
    }

    /// Upload memory for `size` bytes of `target` at `offset`, to be filled now.
    fn claim(&self, target: &GpuBuffer, offset: u32, size: u32) -> Result<Uint8Array, JsValue> {
        let at = self.used.get();
        self.copies.borrow_mut().push((at, target.clone(), offset, size));
        self.used.set(at + size);
        Ok(Uint8Array::new_with_byte_offset_and_length(&self.range()?.into(), at, size))
    }

    fn record_copies(&self, encoder: &GpuEncoder) -> Result<(), JsValue> {
        let copies = self.copies.borrow();
        if copies.is_empty() {
            return Ok(());
        }
        self.buffer.unmap();
        *self.range.borrow_mut() = None;
        for (from, target, offset, size) in copies.iter() {
            encoder.copy_buffer_to_buffer(&self.buffer, *from, target, *offset, *size)?;
        }
        Ok(())
    }

    /// Only valid once the copies are submitted.
    fn remap(&self) {
        if self.range.borrow().is_some() {
            return;
        }
        self.ready.set(false);
        let mapped = self.buffer.map_async(MAP_MODE_WRITE);
        *self.mapped.borrow_mut() = mapped.clone();
        let ready = self.ready.clone();
        spawn_local(async move {
            if JsFuture::from(mapped).await.is_ok() {
                ready.set(true);
            }
        });
    }
}

struct Gpu {
    device: GpuDevice,
    twiddles: GpuBuffer,
    /// Resolves to the cell filter pipeline, or null.
    filter: Promise,
    /// Per number of modes: resolves to [spectrum, average, base].
    shaders: RefCell<HashMap<u32, Promise>>,
    staging: RefCell<Option<Rc<Staging>>>,
    /// Buffers kept for as long as their key stays the same.
    cache: RefCell<HashMap<&'static str, (Key, GpuBuffer)>>,
    ok: Cell<bool>,
}

thread_local! {
    static GPU: RefCell<Option<Rc<Gpu>>> = const { RefCell::new(None) };
    static STARTED: Cell<bool> = const { Cell::new(false) };
    static FRAME: RefCell<Option<JsValue>> = const { RefCell::new(None) };
    /// Jobs queued or running; they share the staging buffer and caches, so
    /// they run one at a time.
    static JOBS: Cell<u32> = const { Cell::new(0) };
    static TAIL: RefCell<Option<Promise>> = const { RefCell::new(None) };
}

fn current() -> Option<Rc<Gpu>> {
    GPU.with(|g| g.borrow().clone())
}

pub fn ready() -> bool {
    current().is_some_and(|g| g.ok.get())
}

/// Forget everything computed from a core instance.
pub fn reset_caches() {
    if let Some(g) = current() {
        g.drop_all();
    }
}

fn buffer(device: &GpuDevice, size: u32, usage: u32, mapped: bool) -> Result<GpuBuffer, JsValue> {
    let d = js::object(&[("size", size.into()), ("usage", usage.into()), ("mappedAtCreation", mapped.into())]);
    device.create_buffer(&d)
}

/// A buffer holding `data` (a typed array).
fn upload(device: &GpuDevice, data: &JsValue, usage: u32) -> Result<GpuBuffer, JsValue> {
    let bytes = js::num(data, "byteLength") as u32;
    let b = buffer(device, bytes.max(16), usage | COPY_DST, false)?;
    device.queue().write_buffer(&b, 0, data)?;
    Ok(b)
}

fn scratch(device: &GpuDevice, size: u32, usage: u32) -> Result<GpuBuffer, JsValue> {
    buffer(device, size, STORAGE | COPY_SRC | usage, false)
}

fn pipeline(device: &GpuDevice, code: &str) -> Result<Promise, JsValue> {
    let module = device.create_shader_module(&js::object(&[("code", code.into())]))?;
    let compute = js::object(&[("module", module), ("entryPoint", "main".into())]);
    Ok(device.create_compute_pipeline_async(&js::object(&[("layout", "auto".into()), ("compute", compute.into())])))
}

fn create_staging(device: &GpuDevice, size: u32) -> Result<Rc<Staging>, JsValue> {
    let b = buffer(device, size, MAP_WRITE | COPY_SRC, true)?;
    let staging = Staging {
        range: RefCell::new(Some(b.get_mapped_range()?)),
        buffer: b,
        size,
        mapped: RefCell::new(Promise::resolve(&JsValue::UNDEFINED)),
        ready: Rc::new(Cell::new(true)),
        used: Cell::new(0),
        copies: RefCell::default(),
    };
    Ok(Rc::new(staging))
}

impl Gpu {
    fn shaders(self: &Rc<Gpu>, nb: u32) -> Result<Promise, JsValue> {
        if let Some(p) = self.shaders.borrow().get(&nb) {
            return Ok(p.clone());
        }
        let codes = [spectrum_shader(nb), shader(AVERAGE_WGSL, nb), shader(BASE_WGSL, nb)];
        let pipelines = codes.iter().map(|c| pipeline(&self.device, c)).collect::<Result<Vec<_>, _>>()?;
        let all = Promise::all(&js::array(pipelines));
        self.shaders.borrow_mut().insert(nb, all.clone());
        let (weak, failed) = (Rc::downgrade(self), all.clone());
        spawn_local(async move {
            if JsFuture::from(failed).await.is_err() {
                if let Some(g) = weak.upgrade() {
                    g.shaders.borrow_mut().remove(&nb);
                }
            }
        });
        Ok(all)
    }

    fn drop_slot(&self, slot: &'static str) {
        if let Some((_, b)) = self.cache.borrow_mut().remove(slot) {
            b.destroy();
        }
    }

    fn drop_all(&self) {
        if let Some(s) = self.staging.borrow_mut().take() {
            s.buffer.destroy();
        }
        for slot in ["cells", "modes", "room", "sub", "matrix", "raw"] {
            self.drop_slot(slot);
        }
    }

    fn holds(&self, slot: &str, key: &Key) -> bool {
        self.cache.borrow().get(slot).is_some_and(|(k, _)| k == key)
    }

    /// The buffer of `slot`, made again when `key` changes.
    fn cached(&self, slot: &'static str, key: Key, make: impl FnOnce() -> Result<GpuBuffer, JsValue>) -> Result<GpuBuffer, JsValue> {
        if let Some((k, b)) = self.cache.borrow().get(slot) {
            if *k == key {
                return Ok(b.clone());
            }
        }
        self.drop_slot(slot);
        let b = make()?;
        self.cache.borrow_mut().insert(slot, (key, b.clone()));
        Ok(b)
    }

    /// The buffer of `slot` with `size` bytes; `fill` it when `key` changes.
    /// The exclusive queue serializes readback and the next upload, so a new
    /// listener or room can overwrite the whole previous allocation.
    fn staged(&self, slot: &'static str, key: Key, size: u32, fill: impl FnOnce(&GpuBuffer) -> Result<(), JsValue>) -> Result<GpuBuffer, JsValue> {
        let held = self.cache.borrow().get(slot).map(|(k, b)| (*k == key, b.clone()));
        let reuse = match held {
            Some((true, b)) => return Ok(b),
            Some((false, b)) if b.size() == size as f64 => Some(b),
            Some(_) => {
                self.drop_slot(slot);
                None
            }
            None => None,
        };
        let b = match reuse {
            Some(b) => b,
            None => scratch(&self.device, size, COPY_DST)?,
        };
        self.cache.borrow_mut().insert(slot, (key, b.clone()));
        fill(&b)?;
        Ok(b)
    }

    async fn staging(&self, size: u32) -> Result<Rc<Staging>, JsValue> {
        let held = self.staging.borrow().clone();
        let staging = match held {
            Some(s) if s.size >= size => {
                let mapped = s.mapped.borrow().clone();
                JsFuture::from(mapped).await?;
                s.range()?;
                s.used.set(0);
                s.copies.borrow_mut().clear();
                s
            }
            old => {
                if let Some(s) = old {
                    s.buffer.destroy();
                }
                let s = create_staging(&self.device, size)?;
                *self.staging.borrow_mut() = Some(s.clone());
                s
            }
        };
        Ok(staging)
    }
}

/// A hidden frame with the `navigator.gpu` to use. Chrome keeps upload memory for the
/// document that asked for a device until that document is gone (20 MB in the tab, 30 MB
/// in the GPU process), whatever is destroyed, so WebGPU gets a document of its own.
fn open_frame() -> Result<JsValue, JsValue> {
    close_frame();
    let document = js::get(&js_sys::global(), "document");
    let frame = js::method(&document, "createElement", &["iframe".into()])?;
    js::set(frame.unchecked_ref(), "hidden", true);
    js::method(&js::get(&document, "documentElement"), "append", &[frame.clone()])?;
    let entry = js::get(&js::get(&js::get(&frame, "contentWindow"), "navigator"), "gpu");
    FRAME.with(|f| *f.borrow_mut() = Some(frame));
    Ok(entry)
}

fn close_frame() {
    if let Some(frame) = FRAME.with(|f| f.borrow_mut().take()) {
        let _ = js::method(&frame, "remove", &[]);
    }
}

/// Request the device and compile the shaders (about half a second), once.
pub fn start() {
    let global = js_sys::global();
    let entry = js::get(&js::get(&global, "navigator"), "gpu");
    if STARTED.get() || !js::present(&entry) || js::get(&global, "GPUBufferUsage").is_undefined() {
        return;
    }
    STARTED.set(true);
    spawn_local(async move {
        let made = async { init(open_frame()?).await }.await;
        if let Err(e) = made {
            js::log_warn(&format!("WebGPU unavailable, ASH synthesis uses WASM: {}", js::message(&e)));
            GPU.with(|g| g.borrow_mut().take());
        }
        if GPU.with(|g| g.borrow().is_none()) {
            close_frame(); // no usable adapter
        }
    });
}

/// Give the device and its memory back; `start` sets them up again.
pub fn stop() {
    if JOBS.get() != 0 || !ready() {
        return;
    }
    if let Some(gpu) = GPU.with(|g| g.borrow_mut().take()) {
        gpu.drop_all();
        let _ = js::method(&gpu.device, "destroy", &[]);
    }
    close_frame();
    STARTED.set(false);
}

async fn init(entry: JsValue) -> Result<(), JsValue> {
    let options = js::object(&[("powerPreference", "high-performance".into())]);
    let adapter = js::settle(js::method(&entry, "requestAdapter", &[options.into()])?).await?;
    if !js::present(&adapter)
        || js::flag(&adapter, "isFallbackAdapter")
        || js::flag(&js::get(&adapter, "info"), "isFallbackAdapter")
    {
        return Ok(());
    }
    let device: GpuDevice = js::settle(js::method(&adapter, "requestDevice", &[])?).await?.unchecked_into();
    let mut twiddles = vec![0.0f32; 2 * N as usize];
    for (k, w) in twiddles.chunks_exact_mut(2).enumerate() {
        let a = (-2.0 * PI * k as f64) / N as f64;
        w[0] = Math::cos(a) as f32;
        w[1] = Math::sin(a) as f32;
    }
    let twiddles = upload(&device, &Float32Array::from(&twiddles[..]), STORAGE)?;
    let filter = pipeline(&device, FILTER_WGSL)?;
    let filter = future_to_promise(async move { Ok(JsFuture::from(filter).await.unwrap_or(JsValue::NULL)) });
    let gpu = Rc::new(Gpu {
        device: device.clone(),
        twiddles,
        filter,
        shaders: RefCell::default(),
        staging: RefCell::default(),
        cache: RefCell::default(),
        ok: Cell::new(false),
    });
    GPU.with(|g| *g.borrow_mut() = Some(gpu.clone()));
    let weak = Rc::downgrade(&gpu);
    let lost = device.lost();
    spawn_local(async move {
        let _ = JsFuture::from(lost).await;
        if let Some(gpu) = weak.upgrade() {
            GPU.with(|g| {
                if g.borrow().as_ref().is_some_and(|cur| Rc::ptr_eq(cur, &gpu)) {
                    g.borrow_mut().take();
                    close_frame();
                }
            });
        }
    });
    // The full grid with 4 modes and a 7-sector room.
    let full = 25 * AZIMS * 2 * (HRIR + 4) * 4 + 7 * 16 * H;
    *gpu.staging.borrow_mut() = Some(create_staging(&device, full)?);
    // 4 modes = default zero-phase crossover, 0 = no LF extension.
    for nb in [4, 0] {
        JsFuture::from(gpu.shaders(nb)?).await?;
    }
    gpu.ok.set(true);
    Ok(())
}

fn encode(gpu: &Gpu, encoder: &GpuEncoder, pipeline: &JsValue, buffers: &[&GpuBuffer], x: u32, y: u32) -> Result<(), JsValue> {
    let pass = encoder.begin_compute_pass();
    pass.set_pipeline(pipeline);
    let layout = js::method(pipeline, "getBindGroupLayout", &[0.into()])?;
    let entries = js::array(buffers.iter().enumerate().map(|(binding, buffer)| {
        let resource = js::object(&[("buffer", JsValue::from((*buffer).clone()))]);
        JsValue::from(js::object(&[("binding", (binding as u32).into()), ("resource", resource.into())]))
    }));
    let group = gpu.device.create_bind_group(&js::object(&[("layout", layout), ("entries", entries.into())]))?;
    pass.set_bind_group(0, &group);
    pass.dispatch_workgroups(x, y);
    pass.end();
    Ok(())
}

/// Chrome's GPU process only looks for finished work on a coarse timer or when
/// commands arrive, so send empty ones until `result` settles.
async fn hurry(device: &GpuDevice, result: &Promise) -> Result<(), JsValue> {
    let waiting = Rc::new(Cell::new(true));
    let (done, result) = (waiting.clone(), result.clone());
    spawn_local(async move {
        let _ = JsFuture::from(result).await;
        done.set(false);
    });
    let channel = MessageChannel::new()?;
    let (port1, port2) = (channel.port1(), channel.port2());
    let limit = now() + 50.0;
    while waiting.get() && now() < limit {
        let next = now() + 0.1;
        device.queue().submit(&Array::new());
        // Not scheduler.yield: it would run ahead of the reply.
        let reply = Promise::new(&mut |resolve, _| port1.set_onmessage(Some(&resolve)));
        port2.post_message(&0.into())?;
        JsFuture::from(reply).await?;
        while now() < next {}
    }
    port1.close();
    Ok(())
}

/// A readback in flight.
struct Submitted {
    read: GpuBuffer,
    mapped: Promise,
    errors: Promise,
}

/// Submit `record(encoder)` and start reading `size` bytes of the buffer it
/// returns.
fn submit(gpu: &Gpu, size: u32, record: impl FnOnce(&GpuEncoder) -> Result<GpuBuffer, JsValue>) -> Result<Submitted, JsValue> {
    let device = &gpu.device;
    device.push_error_scope("out-of-memory");
    device.push_error_scope("validation");
    let read = buffer(device, size, COPY_DST | MAP_READ, false)?;
    let encoder = device.create_command_encoder();
    let result = record(&encoder)?;
    encoder.copy_buffer_to_buffer(&result, 0, &read, 0, size)?;
    device.queue().submit(&Array::of1(&encoder.finish()));
    let errors = Promise::all(&Array::of2(&device.pop_error_scope(), &device.pop_error_scope()));
    let mapped = read.map_async(MAP_MODE_READ);
    Ok(Submitted { read, mapped, errors })
}

async fn collect(s: Submitted) -> Result<Vec<f32>, JsValue> {
    let done = async {
        let mapped = JsFuture::from(s.mapped.clone()).await;
        let errors: Array = JsFuture::from(s.errors.clone()).await?.unchecked_into();
        if let Some(e) = errors.iter().find(js::present) {
            return Err(js::error(js::text(&e, "message")));
        }
        mapped?;
        Ok(Float32Array::new(&s.read.get_mapped_range()?.slice(0)).to_vec())
    }
    .await;
    s.read.destroy();
    done
}

/// What one average reads besides the twiddles.
struct Inputs {
    y: GpuBuffer,
    cell_gain: f64,
    modes: Option<GpuBuffer>,
    room: Option<GpuBuffer>,
    groups: u32,
    group: Option<GpuBuffer>,
    sub: Option<GpuBuffer>,
    room_gain: f64,
    /// (pipeline, raw grid, matrix) to filter the cells first.
    filter: Option<(JsValue, GpuBuffer, GpuBuffer)>,
}

struct Turn(#[allow(dead_code)] js::Turn);

impl Drop for Turn {
    fn drop(&mut self) {
        JOBS.set(JOBS.get().saturating_sub(1));
    }
}

async fn exclusive() -> Turn {
    JOBS.set(JOBS.get() + 1);
    Turn(js::turn(&TAIL).await)
}

/// Called right after submission, while the GPU works.
pub type SubmittedFn<'a> = &'a mut dyn FnMut() -> Result<(), JsValue>;

/// Mean dB spectrum of `elevs` x 72 x 2 cells with `nb` modes. `prepare` gets
/// `size` bytes of upload memory (None if 0) and a list for buffers to delete
/// afterwards.
async fn average_db(
    gpu: &Rc<Gpu>,
    elevs: u32,
    nb: u32,
    size: u32,
    prepare: impl FnOnce(Option<&Staging>, &mut Vec<GpuBuffer>) -> Result<Inputs, JsValue>,
    on_submitted: Option<SubmittedFn<'_>>,
) -> Result<Vec<f64>, JsValue> {
    let mut own = Vec::new();
    let done = average_inner(gpu, elevs, nb, size, prepare, on_submitted, &mut own).await;
    if done.is_err() {
        gpu.drop_all();
    }
    own.iter().for_each(GpuBuffer::destroy);
    done
}

async fn average_inner(
    gpu: &Rc<Gpu>,
    elevs: u32,
    nb: u32,
    size: u32,
    prepare: impl FnOnce(Option<&Staging>, &mut Vec<GpuBuffer>) -> Result<Inputs, JsValue>,
    on_submitted: Option<SubmittedFn<'_>>,
    own: &mut Vec<GpuBuffer>,
) -> Result<Vec<f64>, JsValue> {
    let device = &gpu.device;
    let pipelines: Array = JsFuture::from(gpu.shaders(nb)?).await?.unchecked_into();
    let (spectrum, average, combine) = (pipelines.get(0), pipelines.get(1), pipelines.get(2));
    let up = if size > 0 { Some(gpu.staging(size).await?) } else { None };
    let inputs = prepare(up.as_deref(), own)?;
    let Inputs { y, cell_gain, modes, room, groups, group, sub, room_gain, filter } = inputs;
    let mut words = [0u32; 8];
    words[0] = (room_gain as f32).to_bits();
    words[1] = elevs;
    words[2] = u32::from(room.is_some());
    words[3] = u32::from(sub.is_some());
    words[4] = (cell_gain as f32).to_bits();
    let uniform = upload(device, &Uint32Array::from(&words[..]), UNIFORM)?;
    own.push(uniform.clone());
    let none = upload(device, &Float32Array::new_with_length(4), STORAGE)?;
    own.push(none.clone());
    let sums = scratch(device, elevs * ROWS * 4, 0)?;
    own.push(sums.clone());
    let avg = scratch(device, H * 4, 0)?;
    own.push(avg.clone());
    let channels = if room.is_some() || sub.is_some() { 2 * groups.max(1) } else { 0 };
    let base = if channels > 0 {
        let b = scratch(device, channels * ROWS * 8, 0)?;
        own.push(b.clone());
        b
    } else {
        none.clone()
    };
    let submitted = submit(gpu, H * 4, |encoder| {
        if let Some(up) = &up {
            up.record_copies(encoder)?;
        }
        if let Some((pipeline, grid, matrix)) = &filter {
            encode(gpu, encoder, pipeline, &[grid, matrix, &y], elevs * AZIMS / 2, 1)?;
        }
        if channels > 0 {
            let inputs = [&uniform, room.as_ref().unwrap_or(&none), sub.as_ref().unwrap_or(&none), &base];
            encode(gpu, encoder, &combine, &inputs, ROWS / 64, channels)?;
        }
        let modes = modes.as_ref().unwrap_or(&none);
        let group = group.as_ref().unwrap_or(&none);
        let inputs = [&uniform, &y, &gpu.twiddles, modes, &base, group, &sums];
        encode(gpu, encoder, &spectrum, &inputs, 129, elevs)?;
        encode(gpu, encoder, &average, &[&uniform, &sums, &avg], ROWS / 64, 1)?;
        Ok(avg.clone())
    })?;
    if let Some(up) = &up {
        up.remap();
    }
    let result = submitted.mapped.clone();
    if let Some(on_submitted) = on_submitted {
        let yielded = async {
            let scheduler = js::get(&js_sys::global(), "scheduler");
            if filter.is_some() && js::get(&scheduler, "yield").is_function() {
                js::settle(js::method(&scheduler, "yield", &[])?).await?;
            }
            on_submitted()
        }
        .await;
        if let Err(e) = yielded {
            let _ = collect(submitted).await;
            return Err(e);
        }
    }
    hurry(device, &result).await?;
    let values = collect(submitted).await?;
    if !values.iter().map(|&v| v as f64).sum::<f64>().is_finite() {
        return Err(js::error("non-finite average"));
    }
    Ok(values.into_iter().map(f64::from).collect())
}

/// Mean dB spectrum of the HRIR grid `[25][72][2][256]`.
pub async fn average_grid(flat: &Float32Array) -> Result<Vec<f64>, JsValue> {
    let gpu = current().ok_or_else(|| js::error("WebGPU unavailable"))?;
    let _turn = exclusive().await;
    let device = gpu.device.clone();
    average_db(&gpu, 25, 0, 0, |_, own| {
        let y = upload(&device, flat, STORAGE)?;
        own.push(y.clone());
        Ok(Inputs { y, cell_gain: 1.0, modes: None, room: None, groups: 0, group: None, sub: None, room_gain: 0.0, filter: None })
    }, None)
    .await
}

/// Inputs of the DF average over the engine's cells.
pub struct Calibration<'a> {
    pub core: &'a Core,
    /// The grid to filter on the GPU, if its cells are not filtered yet.
    pub raw_grid: Option<Float32Array>,
    /// Elevation indices averaged.
    pub elevs: &'a [u32],
    pub hp: Option<&'a Hp>,
    pub cells_key: String,
    pub room: Rc<RoomHeld>,
    pub has_sub: bool,
    pub room_gain: f64,
    pub n_fft: u32,
}

fn bytes_of(a: &Float32Array) -> Uint8Array {
    Uint8Array::new_with_byte_offset_and_length(&a.buffer(), a.byte_offset(), a.byte_length())
}

/// DF average (dB per bin) over the engine's cells.
pub async fn calibrate(c: Calibration<'_>, on_submitted: SubmittedFn<'_>) -> Result<Vec<f64>, JsValue> {
    let gpu = current().ok_or_else(|| js::error("WebGPU unavailable"))?;
    let core = c.core;
    let nb = core.engine_modes(0)?;
    let per_elev = AZIMS * 2 * (HRIR + nb) * 4;
    let n_elevs = c.elevs.len() as u32;
    let _turn = exclusive().await;
    let filter = match &c.raw_grid {
        Some(_) if nb == 4 => Some(JsFuture::from(gpu.filter.clone()).await?).filter(js::present),
        _ => None,
    };
    if c.raw_grid.is_some() && filter.is_none() {
        on_submitted()?;
    }
    let cells_key = Key::Text(c.cells_key.clone());
    let new_cells = !gpu.holds("cells", &cells_key);
    let grid_size = match &c.raw_grid {
        _ if !new_cells => 0,
        Some(raw) if filter.is_some() => {
            if gpu.holds("raw", &cells_key) {
                0
            } else {
                raw.byte_length()
            }
        }
        _ => n_elevs * per_elev,
    };
    let groups = c.room.groups;
    let room_bytes = groups * 16 * H;
    let new_room = groups > 0 && !gpu.holds("room", &Key::Room(c.room.clone()));
    let size = grid_size + if new_room { room_bytes } else { 0 };
    let hp_key = Key::Text(format!("{:?}", c.hp.map(|h| (&h.sos, h.fb))));
    let prepare = |up: Option<&Staging>, own: &mut Vec<GpuBuffer>| -> Result<Inputs, JsValue> {
        let staging = || up.ok_or_else(|| js::error("no upload memory"));
        let device = &gpu.device;
        let mut filtering = None;
        if let (Some(pipeline), true, Some(raw)) = (&filter, new_cells, &c.raw_grid) {
            let grid = gpu.staged("raw", cells_key.clone(), raw.byte_length(), |b| {
                staging()?.claim(b, 0, raw.byte_length())?.set(&bytes_of(raw), 0);
                Ok(())
            })?;
            let matrix = gpu.cached("matrix", hp_key.clone(), || {
                let n = HRIR * (HRIR + nb);
                let mut s = core.scratch();
                let ptr = s.alloc(n * 4)?;
                core.engine_cell_matrix(ptr)?;
                upload(device, &core.f32(ptr, n).slice(0, n), STORAGE)
            })?;
            filtering = Some((pipeline.clone(), grid, matrix));
        }
        let y = gpu.staged("cells", cells_key.clone(), n_elevs * per_elev, |b| {
            if filtering.is_some() {
                return Ok(());
            }
            let ptr = core.engine_ptr(0)?;
            let dst = staging()?.claim(b, 0, n_elevs * per_elev)?;
            if c.elevs.iter().enumerate().all(|(i, &ei)| ei == i as u32) {
                dst.set(&core.u8(ptr, dst.length()), 0);
            } else {
                for (k, &ei) in c.elevs.iter().enumerate() {
                    dst.set(&core.u8(ptr + ei * per_elev, per_elev), k as u32 * per_elev);
                }
            }
            Ok(())
        })?;
        let modes = if nb > 0 {
            Some(gpu.cached("modes", hp_key.clone(), || {
                let n = nb * 2 * H;
                let mut s = core.scratch();
                let ptr = s.alloc(n * 4)?;
                core.engine_modes(ptr)?;
                let x = core.f32(ptr, n).to_vec();
                let mut rows = vec![0.0f32; (nb * 2 * ROWS) as usize];
                for b in 0..nb as usize {
                    for k in 0..H as usize {
                        let from = 2 * (b * H as usize + k);
                        let to = 2 * (b * ROWS as usize + (k % 256) * 129 + (k >> 8));
                        rows[to..to + 2].copy_from_slice(&x[from..from + 2]);
                    }
                }
                upload(device, &Float32Array::from(&rows[..]), STORAGE)
            })?)
        } else {
            None
        };
        let room = if groups > 0 {
            Some(gpu.staged("room", Key::Room(c.room.clone()), room_bytes, |b| {
                let dst = staging()?.claim(b, 0, room_bytes)?;
                let spectra = c.room.spectra.as_ref().ok_or_else(|| js::error("room spectra missing"))?;
                for (g, x) in spectra.iter().enumerate() {
                    dst.set(&bytes_of(x), g as u32 * 16 * H);
                }
                Ok(())
            })?)
        } else {
            None
        };
        let group_of_az: Vec<u32> = c.room.group_of_az.iter().map(|&g| g as u32).collect();
        let group = upload(device, &Uint32Array::from(&group_of_az[..]), STORAGE)?;
        own.push(group.clone());
        let sub = if c.has_sub {
            Some(gpu.cached("sub", Key::Number(core.engine_sub_revision()?), || {
                let mut s = core.scratch();
                let ptr = s.alloc(4 * H * 4)?;
                core.room_filter(core.engine_ptr(2)?, c.n_fft, 0, 0, 0, ptr)?;
                upload(device, &core.f32(ptr, 4 * H).slice(0, 4 * H), STORAGE)
            })?)
        } else {
            None
        };
        Ok(Inputs {
            y,
            cell_gain: core.engine_scale()?,
            modes,
            room,
            groups,
            group: Some(group),
            sub,
            room_gain: c.room_gain,
            filter: filtering,
        })
    };
    average_db(&gpu, n_elevs, nb, size, prepare, Some(on_submitted)).await
}

/// Upload memory for cells and room spectra that are still being computed.
/// Without returning to the event loop, fill the views and call `send` with
/// the keys the calibration will use (None = not new).
pub struct Upload {
    gpu: Rc<Gpu>,
    staging: Rc<Staging>,
    pub cells: Uint8Array,
    pub room: Uint8Array,
}

/// None if the upload memory is in use.
pub fn open_upload(cell_bytes: u32, room_bytes: u32) -> Result<Option<Upload>, JsValue> {
    let Some(gpu) = current().filter(|g| g.ok.get() && JOBS.get() == 0) else { return Ok(None) };
    let Some(staging) = gpu.staging.borrow().clone() else { return Ok(None) };
    if !staging.ready.get() || staging.size < cell_bytes + room_bytes {
        return Ok(None);
    }
    let range = staging.range()?;
    let cells = Uint8Array::new_with_byte_offset_and_length(&range, 0, cell_bytes);
    let room = Uint8Array::new_with_byte_offset_and_length(&range, cell_bytes, room_bytes);
    Ok(Some(Upload { gpu, staging, cells, room }))
}

impl Upload {
    pub fn send(self, cells_key: Option<String>, room: Option<Rc<RoomHeld>>) -> Result<(), JsValue> {
        let (cell_bytes, room_bytes) = (self.cells.length(), self.room.length());
        let staging = &self.staging;
        staging.copies.borrow_mut().clear();
        if let Some(key) = cells_key {
            self.gpu.staged("cells", Key::Text(key), cell_bytes, |b| {
                staging.copies.borrow_mut().push((0, b.clone(), 0, cell_bytes));
                Ok(())
            })?;
        }
        if let Some(room) = room {
            self.gpu.staged("room", Key::Room(room), room_bytes, |b| {
                staging.copies.borrow_mut().push((cell_bytes, b.clone(), 0, room_bytes));
                Ok(())
            })?;
        }
        let encoder = self.gpu.device.create_command_encoder();
        staging.record_copies(&encoder)?;
        self.gpu.device.queue().submit(&Array::of1(&encoder.finish()));
        staging.remap();
        Ok(())
    }
}
