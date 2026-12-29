//! ash-core as an instance of its own, and decoding with it.
//!
//! The page's own analysis is linked in (calc.rs). WASM memory cannot shrink, so
//! what needs much of it once (preparing and analyzing a BRIR, decoding files,
//! generating) runs in this instance, which is dropped afterwards with its module
//! (another 3 MB) and made again when needed.

use std::{cell::RefCell, rc::Rc};

use futures_util::lock::Mutex;
use js_sys::{Float32Array, Uint8Array};
use wasm_bindgen::JsValue;

use super::{ash_data, ash_synth, brir, heap::Heap, surround};
use crate::{args, js::*, obj};

thread_local! {
    static MODULE: RefCell<Option<J>> = const { RefCell::new(None) };
    static LOADING: Rc<Mutex<()>> = Rc::default();
    static SETTLE: std::cell::Cell<Option<gloo_timers::callback::Timeout>> = const { std::cell::Cell::new(None) };
    static VERSION: String = {
        let src = doc().find("link[data-app]").str("href");
        src.split_once("?v=").map_or(String::new(), |(_, v)| v.to_string())
    };
}

/// The `?v=` of all assets; index.html sets it.
pub fn version() -> String {
    VERSION.with(String::clone)
}

/// Absolute URL of an asset, with the version.
pub fn versioned(path: &str) -> String {
    let base = doc().str("baseURI");
    match web_sys::Url::new_with_base(&format!("{path}?v={}", version()), &base) {
        Ok(url) => url.href(),
        Err(_) => path.into(),
    }
}

pub async fn fetch_bytes(path: &str) -> R {
    let res = win().ask("fetch", args![versioned(path)]).await?;
    if !res.bool("ok") {
        return Err(error(&format!("{path}: {}", res.f64("status"))));
    }
    res.ask("arrayBuffer", &[]).await
}

fn wasm_api() -> J {
    win().get("WebAssembly")
}

/// `() -> v128` with one relaxed-SIMD instruction. Without support the core runs its
/// plain kernels.
pub fn has_relaxed_simd() -> bool {
    let mut probe = vec![0, 0x61, 0x73, 0x6d, 1, 0, 0, 0, 1, 5, 1, 0x60, 0, 1, 0x7b, 3, 2, 1, 0, 0x0a, 0x3d, 1, 0x3b, 0];
    for _ in 0..3 {
        probe.extend([0xfd, 0x0c]);
        probe.extend([0; 16]);
    }
    probe.extend([0xfd, 0x85, 2, 0x0b]);
    wasm_api().call("validate", args![Uint8Array::from(probe.as_slice())]).truthy()
}

fn holder() -> J {
    win().get("ashMainCoreState")
}

/// The instance; made here if only its module is loaded.
pub fn ash() -> Option<J> {
    if let Some(ex) = holder().get("ex").opt() {
        return Some(ex);
    }
    let module = MODULE.with_borrow(Clone::clone)?;
    let instance = wasm_api().get("Instance").construct(args![&module, J::object()]).ok()?;
    let ex = instance.get("exports");
    ex.call("init", &[]);
    ash_host::set_core(ex.0.clone(), module.0).ok()?;
    holder().set("ex", &ex);
    Some(ex)
}

async fn load_module() -> R {
    let bytes = fetch_bytes("vendor/ash-core/ash-core-simd.wasm").await?;
    // Isolated pages share the core's memory with the ASH workers.
    let bytes = if ash_host::can_share() {
        J::from(ash_host::shared_memory_module(&Uint8Array::new(&bytes.0))?)
    } else {
        bytes
    };
    wasm_api().ask("compile", args![bytes]).await
}

/// The instance, loaded on first use. `None` after a toast if that fails.
pub async fn init_ash() -> Option<J> {
    if let Some(ex) = ash() {
        return Some(ex);
    }
    let loading = LOADING.with(Rc::clone);
    let _one = loading.lock().await;
    if MODULE.with_borrow(Option::is_none) {
        match load_module().await {
            Ok(module) => MODULE.set(Some(module)),
            Err(e) => {
                warn("ash-core unavailable:", &e);
                toast(&format!("Audio engine core unavailable: {}", message(&e)), "error");
            }
        }
    }
    ash()
}

fn unavailable(what: &str) -> JsValue {
    error(&format!("ash-core unavailable for {what}"))
}

/// Drop the instance and its module; later if something uses them.
pub fn settle_ash() {
    if ash_synth::busy() || surround::building() || !ash_host::forget_core() {
        return renew_ash_soon();
    }
    holder().set("ex", NULL);
    MODULE.set(None);
    brir::forget_prepared();
    collect_soon();
}

/// After an analysis; after a generation its own release does it.
pub fn renew_ash_soon() {
    SETTLE.set(Some(gloo_timers::callback::Timeout::new(3_000, || {
        if !ash_synth::holds_edits() {
            settle_ash();
        }
    })));
}

/// Makes Chrome collect what was let go, up to 200 MB of WASM memories, which it
/// does not hurry to do: a large buffer whose pages are never touched. The first
/// only starts a collection, the next ones end it.
pub fn collect_soon() {
    for ms in [200, 1500, 3000] {
        after(ms, || {
            let _ = win().get("ArrayBuffer").construct(args![96 * 1024 * 1024]);
        });
    }
}

/// For a large file, an instance of its own.
async fn decoder(bytes: f64, what: &str) -> R<Heap> {
    let main = init_ash().await.ok_or_else(|| unavailable(what))?;
    if bytes < 1024.0 * 1024.0 {
        return Ok(Heap::new(main));
    }
    let module = MODULE.with_borrow(Clone::clone).ok_or_else(|| unavailable(what))?;
    let ex = wasm_api().ask("instantiate", args![module, J::object()]).await?.get("exports");
    ex.call("init", &[]);
    Ok(Heap::new(ex))
}

/// `{sampleRate, numChannels, numFrames, channels}` of a WAV file's bytes.
pub async fn decode_wav(bytes: J) -> R {
    let data = Uint8Array::new(&bytes.0);
    let heap = decoder(data.length() as f64, "WAV decode").await?;
    let (input, info) = (heap.put_u8(&data), heap.alloc(64));
    let rc = heap.run("wav_info", args![input, data.length(), info])?;
    let m = heap.read_f64(info, 8).to_vec();
    let [rate, channels, frames, format, bits, offset, frame_bytes, sample_bytes] = m[..] else { return Err(unavailable("WAV decode")) };
    let unsupported = || error(&format!("Unsupported WAV encoding: format={format}, bits={bits}"));
    match rc as i32 {
        0 => {}
        1 => return Err(error("File is too small to be a valid RIFF WAV.")),
        2 => return Err(error("Invalid RIFF/WAVE header.")),
        3 => return Err(error("Missing audio data or fmt chunk in WAV file.")),
        _ => return Err(unsupported()),
    }
    let code = heap.run("wav_format_code", args![format, bits])?;
    if code < 0.0 && frames > 0.0 {
        return Err(unsupported());
    }
    let n = frames as usize;
    let out = heap.alloc(channels as usize * n * 4);
    heap.run("wav_decode", args![input, data.length(), out, frames, channels, offset, frame_bytes, sample_bytes, code])?;
    let list: J = (0..channels as usize).map(|c| heap.read_f32(out + (c * n * 4) as u32, n).into()).collect();
    drop(heap);
    if data.length() >= 1024 * 1024 {
        collect_soon();
    }
    Ok(obj! { "sampleRate" => rate, "numChannels" => channels, "numFrames" => frames, "channels" => list })
}

/// `{descr, shape, values}` of a .npy file's bytes.
pub async fn parse_npy(bytes: J) -> R {
    let data = Uint8Array::new(&bytes.0);
    let heap = decoder(data.length() as f64, "NPY decode").await?;
    let (input, info, name) = (heap.put_u8(&data), heap.alloc(128), heap.alloc(32));
    let rc = heap.run("npy_info", args![input, data.length(), info, name, 32])? as i32;
    let m = heap.read_f64(info, 16).to_vec();
    let descr = String::from_utf8_lossy(&heap.read_u8(name, (m[5] as usize).min(32)).to_vec()).into_owned();
    match rc {
        0 => {}
        1 => return Err(error("Invalid NPY file header.")),
        2 => return Err(error("Unsupported NPY header format.")),
        4 => return Err(error("Invalid NPY data length.")),
        _ => return Err(error(&format!("Unsupported NPY dtype: {descr}"))),
    }
    let (offset, double, n) = (m[1], m[2] == 1.0, m[3] as usize);
    let size = if double { 8 } else { 4 };
    let out = heap.alloc(n * size);
    if heap.run("npy_decode", args![input, data.length(), offset, size as u32, out, n as u32])? == 0.0 {
        return Err(error("Invalid NPY data length."));
    }
    let values: J = if double { heap.read_f64(out, n).into() } else { heap.read_f32(out, n).into() };
    let shape: J = m[6..6 + m[4] as usize].iter().map(|&d| d.into()).collect();
    drop(heap);
    if data.length() >= 1024 * 1024 {
        collect_soon();
    }
    Ok(obj! { "descr" => descr, "shape" => shape, "values" => values })
}

/// The datasets of a SOFA file (a Blob, read in pieces so that it is in memory only
/// once, or bytes), as they are in the file.
pub async fn parse_sofa(source: &J, name: &str) -> R {
    const PIECE: f64 = 4.0 * 1024.0 * 1024.0;
    let file = if source.get("slice").is_fn() && source.get("size").some() { source.clone() } else { super::export::blob(source, "") };
    let size = file.f64("size");
    let heap = decoder(size, "SOFA decode").await?;
    let input = heap.alloc(size as usize);
    let mut at = 0.0;
    while at < size {
        let part = Uint8Array::new(&file.call("slice", args![at, at + PIECE]).ask("arrayBuffer", &[]).await?.0);
        heap.u8_view(input + at as u32, part.length() as usize).set(&part, 0);
        at += PIECE;
    }
    let (info, texts) = (heap.alloc(128), heap.alloc(128));
    match heap.run("sofa_info", args![input, size, info, texts, 128])? as i32 {
        0 => {}
        2 => return Err(error("Missing Data.IR dataset in SOFA file.")),
        _ => return Err(error("Failed to parse SOFA file (HDF5).")),
    }
    let m = heap.read_f64(info, 16).to_vec();
    let (count, ears, len) = (m[0] as usize, m[1] as usize, m[2] as usize);
    let rows = if m[14] > 0.0 { m[14] as usize } else { count }; // responses to read at a time
    let text = String::from_utf8_lossy(&heap.read_u8(texts, (m[11] as usize).min(128)).to_vec()).to_lowercase();
    let mut text = text.split('\0');
    let mut word = |default: &str| text.next().filter(|t| !t.is_empty()).unwrap_or(default).to_string();
    let (kind, units) = (word("spherical"), word("degree"));

    let ir = Float32Array::new_with_length((count * ears * len) as u32);
    let out = heap.alloc(rows * ears * len * 4);
    for row in (0..count).step_by(rows.max(1)) {
        let n = rows.min(count - row) * ears * len;
        let ok = if m[14] > 0.0 {
            heap.run("sofa_ir_rows", args![input, size, row as u32, rows.min(count - row) as u32, out, n as u32])?
        } else {
            heap.run("sofa_decode_f32", args![input, size, 0, out, n as u32])?
        };
        if ok == 0.0 {
            return Err(error("Failed to read Data.IR dataset from SOFA file."));
        }
        ir.set(&heap.f32_view(out, n), (row * ears * len) as u32);
    }
    heap.free(out);
    let read = |which: u32, n: usize, what: &str| -> R {
        let out = heap.alloc(n * 8);
        if heap.run("sofa_decode_f64", args![input, size, which, out, n as u32])? == 0.0 {
            return Err(error(&format!("Failed to read {what} dataset from SOFA file.")));
        }
        let values = heap.read_f64(out, n);
        heap.free(out);
        Ok(values.into())
    };
    let positions = if m[12] != 0.0 && m[4] > 0.0 { read(1, m[4] as usize, "SourcePosition")? } else { NULL };
    // As upstream, the delays are only metadata.
    let delays = if m[13] != 0.0 && m[5] > 0.0 { read(2, m[5] as usize, "Data.Delay")? } else { NULL };
    let shape: J = if m[13] != 0.0 { m[7..7 + m[6] as usize].iter().map(|&d| d.into()).collect() } else { NULL };
    let positions = match positions.0.is_null() {
        true => NULL,
        false => js_sys::Float64Array::from(ash_data::normal_positions(&positions.f64s(), &kind, &units, count).as_slice()).into(),
    };
    Ok(obj! {
        "name" => name, "fs" => if m[3] > 0.0 { m[3] } else { 48000.0 },
        "nMeasurements" => count as u32, "nReceivers" => ears as u32, "irLen" => len as u32,
        "irFlat" => ir, "sourcePositions" => positions, "delays" => delays, "delayShape" => shape,
    })
}

/// A four-channel WAV file, 32-bit float or 24-bit. In pieces, so that a long BRIR
/// does not grow the page's memory.
pub fn wav_4ch(channels: &J, rate: u32, float: bool, clamp: bool) -> Option<Uint8Array> {
    const HEADER: usize = 44;
    const PIECE: usize = 4096;
    let ch: Vec<Float32Array> = channels.iter().take(4).filter_map(|c| c.to()).collect();
    let frames = ch.first()?.length() as usize;
    if ch.len() < 4 || frames == 0 {
        return None;
    }
    let frame = if float { 16 } else { 12 };
    let file = Uint8Array::new_with_length((HEADER + frames * frame) as u32);
    let (mut samples, mut bytes) = (vec![0.0; 4 * PIECE], vec![0; HEADER + PIECE * frame]);
    for at in (0..frames).step_by(PIECE) {
        let n = PIECE.min(frames - at);
        for (c, ch) in ch.iter().enumerate() {
            ch.subarray(at as u32, (at + n) as u32).copy_to(&mut samples[c * n..(c + 1) * n]);
        }
        let len = ash_core::analyzer::wav_encode_4ch(&samples[..4 * n], n, rate, float, clamp, &mut bytes);
        file.subarray((HEADER + at * frame) as u32, (at * frame + len) as u32).copy_from(&bytes[HEADER..len]);
        if at == 0 {
            let data = (frames * frame) as u32;
            bytes[4..8].copy_from_slice(&(data + HEADER as u32 - 8).to_le_bytes());
            bytes[40..44].copy_from_slice(&data.to_le_bytes());
            file.subarray(0, HEADER as u32).copy_from(&bytes[..HEADER]);
        }
    }
    Some(file)
}

fn gcd(a: u32, b: u32) -> u32 {
    if b == 0 { a } else { gcd(b, a % b) }
}

/// Python's `round`: halves go to the even number.
pub fn round_half_even(x: f64) -> f64 {
    x.round_ties_even()
}

/// As scipy's `resample_poly` (Kaiser 5.0), to the exact length. The instance must be
/// loaded.
pub fn resample(input: &Float32Array, from: f64, to: f64) -> R<Float32Array> {
    let g = gcd(round(to) as u32, round(from) as u32).max(1);
    let (up, down) = (round(to) as u32 / g, round(from) as u32 / g);
    if up == down {
        return Ok(input.slice(0, input.length()));
    }
    let most = up.max(down);
    let half = 10 * most;
    let mut taps = vec![0.0; 2 * half as usize + 1];
    ash_core::analyzer::kaiser_lowpass(taps.len(), 1.0 / most as f64, 5.0, &mut taps);
    let taps: Vec<f32> = taps.iter().map(|t| (t * up as f64) as f32).collect();
    let heap = Heap::new(ash().ok_or_else(|| unavailable("resampling"))?);
    let n = input.length() as usize;
    let made = (n * up as usize).div_ceil(down as usize);
    let wanted = round_half_even(n as f64 * to / from) as usize;
    let (x, t) = (heap.put_f32(input), heap.put_f32(&Float32Array::from(taps.as_slice())));
    let out = heap.alloc(made.max(wanted) * 4);
    heap.run("resample_poly", args![x, n as u32, t, taps.len() as u32, up, down, half, out, made as u32])?;
    let result = Float32Array::new_with_length(wanted as u32);
    result.set(&heap.f32_view(out, made.min(wanted)), 0);
    Ok(result)
}

/// Integrated loudness (ITU-R BS.1770), measured in a worker.
pub async fn lufs(channels: J, rate: f64) -> R<f64> {
    init_ash().await.ok_or_else(|| unavailable("loudness"))?;
    ash_host::lufs(channels.0, rate).await
}

pub fn init() {
    win().set("ashMainCoreState", obj! { "ex" => NULL });
    let hooks = obj! {
        "ensureSofaIr" => function(|[sofa, ..]| Ok(wasm_bindgen_futures::future_to_promise(async { Ok(ash_data::ensure_ir(sofa).await.into()) }).into())),
        "ensureRoomSectors" => function(|[room, ..]| Ok(wasm_bindgen_futures::future_to_promise(async { Ok(ash_data::ensure_sectors(room).await.into()) }).into())),
        "resample" => function(|[input, from, to, ..]| match input.to::<Float32Array>() {
            Some(input) => resample(&input, from.num(), to.num()).map(Into::into),
            None => resample(&Float32Array::new(&input.0), from.num(), to.num()).map(Into::into),
        }),
        "fetchNpy" => function(|[path, ..]| Ok(wasm_bindgen_futures::future_to_promise(async move { ash_data::matrix(&path.text()).await.map(Into::into) }).into())),
        "forgetNpy" => function(|_| DONE),
        "warn" => function(|[text, ..]| {
            toast(&text.text(), "warn");
            DONE
        }),
    };
    if let Err(e) = ash_host::configure(versioned("js/worker.js"), &hooks.0) {
        warn("ASH host not configured:", &e);
    }
    win().on("pagehide", |_| ash_host::terminate_workers());

    expose_async("initAshMainCore", |_| async { Ok(init_ash().await.unwrap_or(NULL).into()) });
    expose("resampleExactMainWasm", |[input, from, to, ..]| {
        resample(&Float32Array::new(&input.0), from.num(), to.num()).map(Into::into)
    });
    expose_async("computeIntegratedLufsInWorker", |[channels, rate, ..]| async move { Ok(lufs(channels, rate.num()).await?.into()) });
    expose_async("parseNpyArrayBuffer", |[bytes, ..]| async { parse_npy(bytes).await.map(Into::into) });
    expose_async("encode4chWavBuffer", |[channels, rate, format, clamp, ..]| async move {
        let float = format.0.as_string().is_none_or(|f| f == "32f");
        Ok(wav_4ch(&channels, rate.num() as u32, float, clamp.0 != false).map_or(NULL, |f| f.buffer().into()).into())
    });
    expose("prewarmAshWorkers", |_| {
        ash_synth::prewarm();
        DONE
    });
    // For the console and the tests.
    win().set("ashHost", obj! {
        "dropEdits" => function(|_| {
            ash_host::drop_edits();
            DONE
        }),
        "dropReuse" => function(|_| {
            ash_host::drop_reuse();
            DONE
        }),
        "startGpu" => function(|_| {
            ash_host::start_gpu_when_idle()?;
            DONE
        }),
        "gpuReady" => function(|_| Ok(ash_host::gpu_ready().into())),
    });
}
