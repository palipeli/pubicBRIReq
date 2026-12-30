//! briq-surround: stereo upmixed to eight virtual speakers, each folded to the ears
//! with its room or HRTF pair (`native/briq-surround`). Routing and gains follow
//! upstream's Equalizer APO configuration.
//!
//! The stage takes the files and, if asked to, the live input; its output goes
//! through the second briq chain, which has no BRIR. If the core fails, that is an
//! error; there is no other implementation.

use std::{cell::{Cell, RefCell}, rc::Rc};

use briq_surround::{params::{self, SPEAKERS}, speaker_gain_lin};
use futures_channel::oneshot;
use futures_util::{future::{select, Either}, lock::Mutex};
use gloo_timers::callback::Timeout;
use js_sys::{Float32Array, Float64Array};
use serde_json::{json, Value};

use super::{ash_data::{self as data, ash}, ash_synth as synth, briq, calc, cores, engine::{self, ctx, db_gain}, heap::Heap, mushra, persist, state::{grid, sample_rate, GRID_SIZE}};
use crate::{args, js::*, obj};

const LFE: usize = 3;
const PATHS: usize = 16;
const HRIR_TAPS: usize = 256;
const STORE_KEY: &str = "upmix71BrirV5";

/// 16 paths (speaker by ear) back to back.
struct RoomSet {
    floats: Float32Array,
    fs: f64,
    taps: usize,
}

/// A set prepared for the context's rate.
struct Prepared {
    floats: Float32Array,
    taps: usize,
    rate: f64,
    key: String,
    room: bool,
}

struct Stage {
    ctx: J,
    node: J,
    input: J,
    output: J,
    key: String,
    taps: usize,
    collapsed: bool,
    large: bool, // the 512 partition variant
    loaded: Rc<RefCell<Vec<oneshot::Sender<()>>>>,
}

/// Power sums of the room set at the ears, for the graph.
pub struct Aggregate {
    key: String,
    pub left: Vec<f64>,
    pub right: Vec<f64>,
    pub norm: f64,
    /// Mean of all active paths, with its own 1 kHz norm.
    pub mean: Vec<f64>,
    pub mean_norm: f64,
}

struct Spectra {
    key: String,
    paths: Vec<[Vec<f64>; 3]>, // re, im, power
}

thread_local! {
    static CORE: RefCell<Option<J>> = const { RefCell::new(None) };
    static DROP_CORE: Cell<Option<Timeout>> = const { Cell::new(None) };
    static BYTES_128: RefCell<Option<J>> = const { RefCell::new(None) };
    static BYTES_512: RefCell<Option<J>> = const { RefCell::new(None) };
    static DROP_BYTES: Cell<Option<Timeout>> = const { Cell::new(None) };
    static ROOM: RefCell<Option<Rc<RoomSet>>> = const { RefCell::new(None) };
    static GRID: RefCell<Option<(String, Float32Array)>> = const { RefCell::new(None) };
    static GRID_LOCK: Rc<Mutex<()>> = Rc::default();
    static BUILDING: Cell<bool> = const { Cell::new(false) };
    static TEST_PAIRS: RefCell<Option<Float32Array>> = const { RefCell::new(None) };
    static PREPARED: RefCell<Option<Rc<Prepared>>> = const { RefCell::new(None) };
    static STAGE: RefCell<Option<Rc<Stage>>> = const { RefCell::new(None) };
    static STAGE_LOCK: Rc<Mutex<()>> = Rc::default();
    static WIRED: RefCell<Option<[bool; 3]>> = const { RefCell::new(None) }; // files, live, multichannel
    static FAILED_AT: Cell<f64> = const { Cell::new(f64::NEG_INFINITY) };
    static UPDATE: Cell<Option<Timeout>> = const { Cell::new(None) };
    static SPECTRA: RefCell<Option<Rc<Spectra>>> = const { RefCell::new(None) };
    static AGGREGATE: RefCell<Option<Rc<Aggregate>>> = const { RefCell::new(None) };
    static PEAK: RefCell<Vec<(String, f64)>> = const { RefCell::new(Vec::new()) };
    static FILE: RefCell<Option<J>> = const { RefCell::new(None) }; // a multichannel file
    static FILE_NODE: RefCell<Option<J>> = const { RefCell::new(None) };
    static FILE_GAIN: RefCell<Option<J>> = const { RefCell::new(None) };
}

// --- Settings ---

fn cfg() -> J {
    state().get("upmix71")
}

fn channel(id: &str) -> J {
    cfg().get("channels").get(id)
}

/// Bring settings of an older version up to date.
fn migrate() {
    let mut value = cfg().value();
    params::migrate_state(&mut value);
    for (key, v) in value.as_object().into_iter().flatten() {
        if key != "channels" && key != "brirSetMeta" {
            cfg().set(key, from_value(v));
        }
    }
}

fn mode() -> String {
    cfg().str("mode")
}

fn multichannel() -> bool {
    matches!(mode().as_str(), "true51" | "true71" | "downmix71")
}

fn exact() -> bool {
    cfg().str("profile") == "exact"
}

fn has_lfe() -> bool {
    !exact() && mode() != "2.0" && mode() != "downmix71"
}

fn enabled() -> bool {
    cfg().bool("enabled")
}

fn takes_files() -> bool {
    cfg().get("files").0 != false
}

fn from_room() -> bool {
    cfg().str("source") == "brir"
}

/// Signed azimuth (negative = left) to that of the ASH grid.
fn grid_azimuth(azimuth: f64) -> f64 {
    (-azimuth).rem_euclid(360.0)
}

/// Direction of a speaker on the 5° grid.
fn direction(id: &str) -> (f64, f64) {
    let ch = channel(id);
    let near = |v: f64| round(v / 5.0) * 5.0;
    (near(grid_azimuth(ch.f64_or("azimuthDeg", 0.0))) % 360.0, near(ch.f64_or("elevationDeg", 0.0)).clamp(-60.0, 60.0))
}

fn directions_key() -> String {
    SPEAKERS.iter().map(|id| format!("{},{}", channel(id).f64("azimuthDeg"), channel(id).f64("elevationDeg"))).collect::<Vec<_>>().join(";")
}

/// The preparation settings that change the impulse responses: symmetric centre,
/// direct sound of the fronts and of the centre in dB, tail diffusion.
fn shaping() -> (bool, f64, f64, bool) {
    let c = cfg();
    let free = !exact();
    (free && c.bool("centerSymmetrize"), c.f64_or("frontDirectDb", 0.0), if free { c.f64_or("centerDirectDb", 0.0) } else { 0.0 }, free && c.get("decorrelateTail").0 != false)
}

/// Direct sound is looked for in the first 10 ms.
fn search_length(taps: usize, fs: f64) -> usize {
    (round(0.010 * fs) as usize).min(taps).max(32)
}

/// The core's parameter block: 0..64 matrix by speaker and input, 64.. gains,
/// 72.. whole and 83.. fractional delays, 80 preamp, 81 exact, 82 taps, 91..96 the
/// subwoofer's lowpass.
fn block(rate: f64, taps: usize) -> [f32; 128] {
    params::params_block(&cfg().value(), rate, taps as i32, peak_db("2.0"))
}

fn gain_of(speaker: usize, mode: &str) -> f64 {
    let ch = channel(SPEAKERS[speaker]);
    let flags = 1 | (ch.bool("muted") as i32) << 1;
    speaker_gain_lin(params::mode_code(mode), speaker as i32, ch.f64_or("gainDb", 0.0), flags, !exact() as i32) as f64
}

// --- Core for what is not real time ---

pub fn core() -> Option<J> {
    CORE.with_borrow(Clone::clone)
}

async fn wasm_bytes(large: bool) -> R {
    let slot = if large { &BYTES_512 } else { &BYTES_128 };
    let held = slot.with_borrow(Clone::clone);
    let bytes = match held {
        Some(bytes) => bytes,
        None => cores::fetch_bytes(if large { "vendor/briq-surround/briq-surround-512.wasm" } else { "vendor/briq-surround/briq-surround-128simd.wasm" }).await?,
    };
    slot.set(Some(bytes.clone()));
    DROP_BYTES.set(Some(Timeout::new(5_000, || {
        BYTES_128.set(None);
        BYTES_512.set(None);
    })));
    Ok(bytes)
}

async fn ensure_core() -> R {
    let ex = match core() {
        Some(core) => core,
        None => {
            let bytes = wasm_bytes(false).await?;
            let ex = win().get("WebAssembly").ask("instantiate", args![bytes, J::object()]).await?.at("instance.exports");
            CORE.set(Some(ex.clone()));
            ex
        }
    };
    DROP_CORE.set(Some(Timeout::new(5_000, || {
        CORE.set(None);
    })));
    Ok(ex)
}

/// Immediately release the non-realtime surround core and cached WASM bytes when hidden.
pub fn on_hidden() {
    DROP_CORE.set(None);
    DROP_BYTES.set(None);
    CORE.set(None);
    BYTES_128.set(None);
    BYTES_512.set(None);
}

/// Upstream's estimate of the peak for a layout ("2.0", "5.1", "7.1"), or the worst
/// case without a room set.
fn peak_db(layout: &str) -> f64 {
    let mode = match layout { "2.0" => "2.0", "5.1" => "true51", _ => "upmix71" };
    let gains: [f64; 8] = std::array::from_fn(|s| gain_of(s, mode));
    estimate(&gains, layout).unwrap_or_else(|| {
        let mut value = cfg().value();
        value["autoPreampMode"] = json!("off");
        let p = params::params_block(&value, 48000.0, 256, 0.0);
        params::worst_case_db(p[..64].try_into().unwrap_or(&[0.0; 64]), &gains)
    })
}

fn estimate(gains: &[f64; 8], layout: &str) -> Option<f64> {
    let set = PREPARED.with_borrow(Clone::clone).filter(|s| s.room)?;
    let band = if layout == "2.0" { cfg().str("autoPreampMode") } else { "all".into() };
    let key = format!("{}|{gains:?}|{band}", set.key);
    if let Some(db) = PEAK.with_borrow(|p| p.iter().find(|p| p.0 == key).map(|p| p.1)) {
        return Some(db);
    }
    let heap = Heap::new(core()?);
    let (lo, hi) = match band.as_str() { "low" => (10, 120), "mid" => (800, 1200), _ => (10, 19000) };
    let n = (PATHS * set.taps) as u32;
    let staged = heap.run("peak_ir_reserve", args![n]).ok()? as u32;
    heap.f32_view(staged, n as usize).set(&set.floats, 0);
    let weights: Vec<f32> = gains.iter().flat_map(|g| [*g as f32; 2]).collect();
    let at = heap.run("staging_ptr", &[]).ok()? as u32;
    heap.f32_view(at, PATHS).copy_from(&weights);
    let db = heap.run("peak_db_from_ir", args![set.taps as u32, set.rate, lo, hi]).ok().filter(|v| v.is_finite())?;
    let _ = heap.run("peak_ir_reserve", args![0]);
    PEAK.with_borrow_mut(|p| {
        p.truncate(7);
        p.insert(0, (key, db));
    });
    Some(db)
}

fn preamp_db() -> f64 {
    params::auto_preamp_db(&cfg().value(), peak_db("2.0"))
}

// --- Listener's HRIRs ---

pub fn building() -> bool {
    BUILDING.get()
}

/// Wait for a grid being built.
pub async fn grid_built() {
    let lock = GRID_LOCK.with(Rc::clone);
    let _one = lock.lock().await;
}

fn grid_key(sofa: &J) -> String {
    format!("{}|{}|{}", sofa.get("loadedListenerKey").or(sofa.get("name")).text(), sofa.f64("fs"), value_of("ashDirCorrectionSelect"))
}

/// The listener's grid of HRIRs: 25 elevations, 72 azimuths, 2 ears, 256 taps.
async fn hrir_grid() -> R<Float32Array> {
    synth::want_loaded().await;
    let lock = GRID_LOCK.with(Rc::clone);
    let _one = lock.lock().await;
    while synth::busy() {
        sleep(100).await;
    }
    let sofa = ash().get("loadedListenerSofa");
    if !sofa.truthy() {
        return Err(error("no listener loaded — pick one in the Room drawer"));
    }
    let key = grid_key(&sofa);
    if let Some(grid) = GRID.with_borrow(|g| g.as_ref().filter(|g| g.0 == key).map(|g| g.1.clone())) {
        return Ok(grid);
    }
    cores::init_ash().await.ok_or_else(|| error("ash-core unavailable"))?;
    set_status("Preparing the listener's HRTF grid…");
    BUILDING.set(true);
    let choice = value_of("ashDirCorrectionSelect");
    let built = ash_host::grid_flat(sofa.0.clone(), obj! {
        "dirFixUi" => choice.as_str(), "dirFix" => data::direction_fix(&choice), "lfSuppression" => false, "suppCutoffHz" => 120,
        "suppZeroPhase" => false, "preprocessed" => sofa.bool("ashPreprocessed"), "maxWorkers" => 3,
        "onProgress" => function(|_| DONE), "progress" => function(|_| DONE),
    }.0).await;
    BUILDING.set(false);
    let grid = Float32Array::new(&built?);
    data::release_ir(&sofa);
    synth::schedule_release(5000);
    if enabled() {
        GRID.set(Some((key, grid.clone())));
    }
    Ok(grid)
}

/// HRIR pairs at 44.1 kHz for directions (signed azimuth, elevation), back to back.
/// An elevation above the grid's top row (the overhead speaker of 22.2)
/// takes the azimuth average of that row: overhead there is no azimuth.
pub async fn hrirs(directions: &[(f64, f64)]) -> R<Float32Array> {
    let grid = hrir_grid().await?;
    let out = Float32Array::new_with_length((directions.len() * 2 * HRIR_TAPS) as u32);
    let pair = 2 * HRIR_TAPS as u32;
    for (i, &(azimuth, elevation)) in directions.iter().enumerate() {
        let row = round((elevation.clamp(-60.0, 60.0) + 60.0) / 5.0) as u32;
        if elevation > 60.0 {
            let mut acc = vec![0.0f32; 2 * HRIR_TAPS];
            for column in 0..72 {
                let at = (row * 72 + column) * pair;
                for (sample, &v) in acc.iter_mut().zip(&grid.subarray(at, at + pair).to_vec()) {
                    *sample += v;
                }
            }
            for sample in &mut acc {
                *sample /= 72.0;
            }
            out.set(&Float32Array::from(&acc[..]), i as u32 * pair);
            continue;
        }
        let column = round(grid_azimuth(azimuth) / 5.0) as u32 % 72;
        let at = (row * 72 + column) * pair;
        out.set(&grid.subarray(at, at + pair), i as u32 * pair);
    }
    Ok(out)
}

/// The Room panel's listener has changed.
pub fn listener_changed() {
    if enabled() && !from_room() {
        update_soon();
    }
    show_status();
}

// --- Room set ---

/// What the room set depends on, to tell when it is out of date.
fn room_key() -> String {
    let listener = match value_of("ashListenerTypeSelect").as_str() {
        "user_sofa" => {
            let s = ash().get("loadedListenerSofa");
            format!("user:{}|{}|{}", s.str("name"), s.get("nMeasurements").or("".into()).num(), s.f64("fs"))
        }
        kind => format!("{kind}:{}:{}", value_of("ashDatasetSelect"), data::chosen_listener().map_or(String::new(), |l| l.str("id"))),
    };
    let mut parts = vec![data::room_label(), listener, directions_key()];
    parts.extend(["ashDirectGainSlider", "ashRoomTargetSelect", "ashDriverEarSelect", "ashLoudnessSelect", "ashLfExtSelect", "ashLfXoverSlider",
        "ashDirCorrectionSelect", "ashSampleRateSelect", "advSpatialRes", "ashFlGainInput", "ashFrGainInput"].map(value_of));
    parts.extend([ctx().map_or(String::new(), |c| num_text(c.f64("sampleRate"))), cfg().str("profile"),
        if cfg().bool("centerSymmetrize") { "symC" } else { "rawC" }.into(), "v5".into()]);
    parts.join("|")
}

fn room() -> Option<Rc<RoomSet>> {
    ROOM.with_borrow(Clone::clone)
}

fn use_room(floats: &Float32Array, fs: f64) {
    let taps = floats.length() as usize / PATHS;
    ROOM.set(Some(Rc::new(RoomSet { floats: floats.slice(0, (PATHS * taps) as u32), fs, taps })));
    forget_prepared();
}

fn forget_prepared() {
    PREPARED.set(None);
    SPECTRA.set(None);
    AGGREGATE.set(None);
}

/// Bring the room set back from the store.
async fn restore() -> bool {
    let meta = cfg().get("brirSetMeta");
    if room().is_some() || !meta.bool("key") {
        return room().is_some();
    }
    let saved = persist::get("kv", STORE_KEY).await;
    if saved.get("key") != meta.get("key") || !saved.bool("data") {
        cfg().set("brirSetMeta", NULL); // another one took its place
        return false;
    }
    use_room(&Float32Array::new(&saved.get("data").0), saved.f64_or("fs", 48000.0));
    true
}

/// Mix two pairs of measurements around a direction in between, with aligned peaks and
/// the energy of the first.
fn blend(heap: &Heap, main: &Float32Array, other: &Float32Array, w: f64, fs: f64) -> R<Float32Array> {
    let n = main.length().min(other.length()) as usize;
    let (a, b, out) = (heap.put_f32(main), heap.put_f32(other), heap.alloc(n * 4));
    heap.run("blend_neighbor_pair", args![a, b, n as u32, search_length(n, fs) as u32, w, out])?;
    Ok(heap.read_f32(out, n))
}

/// Generate the room set with the settings of the Room panel, all speakers in one run.
/// The panel's gains of the front pair are in it, those of this one are not.
async fn generate(report: Rc<dyn Fn(f64, &str)>) -> R<()> {
    const IDS: [&str; 7] = ["FL", "FR", "C", "SL", "SR", "RL", "RR"];
    synth::want_loaded().await;
    let wanted = IDS.map(direction);
    let positions = ash().at("loadedListenerSofa.sourcePositions");
    let positions = if positions.truthy() { positions.f64s() } else { vec![] };
    // A direction measured 1.5° or more away is mixed with the neighbour on the other
    // side.
    let choice = value_of("ashDirCorrectionSelect");
    let plan: Vec<(f64, f64, f64)> = wanted.iter().map(|&(az, el)| {
        let i = if positions.is_empty() { None } else { Some(data::nearest_direction(&positions, az, el, &choice)) };
        let off = i.map_or(0.0, |i| (positions[i * 3] - az + 540.0).rem_euclid(360.0) - 180.0);
        if off.abs() < 1.5 { (0.0, off, az) } else { ((off.abs() / 5.0).min(0.5), off, (az - off.signum() * 5.0).rem_euclid(360.0)) }
    }).collect();
    let mixed = plan.iter().any(|p| p.0 > 0.0);
    let dir = |az: f64, el: f64| obj! { "azimDeg" => az, "elevDeg" => el };
    let mut dirs: Vec<J> = wanted.iter().map(|d| dir(d.0, d.1)).collect();
    if mixed {
        dirs.extend(plan.iter().zip(&wanted).map(|(p, d)| dir(p.2, d.1)));
    }
    let front = |name: &str| Some(parse_float(&value_of(name))).filter(|v| v.is_finite()).unwrap_or(0.0);
    let (left, right) = (front("ashFlGainInput"), front("ashFrGainInput"));
    let gains: J = (0..dirs.len()).map(|i| [left, right].get(i).copied().unwrap_or(0.0).into()).collect();
    report(0.0, "Synthesizing 7-speaker BRIR set (full ASH pipeline)…");
    // At the context's rate, which saves resampling.
    let rate = ctx().map_or(0.0, |c| c.f64("sampleRate"));
    let made = synth::capture_pairs(dirs.into_iter().collect(), gains, rate, false, Some(report)).await?;
    let (pairs, fs) = (made.get("pairs"), made.f64("fs"));
    let part = |i: usize, ear: usize| pairs.idx(i).idx(ear).to::<Float32Array>().ok_or_else(|| error("Captured BRIR set is incomplete."));
    let core = ensure_core().await?;
    let mut ready: Vec<[Float32Array; 2]> = Vec::new();
    for (i, p) in plan.iter().enumerate() {
        let mut ears = [part(i, 0)?, part(i, 1)?];
        if p.0 > 0.0 {
            for (ear, ir) in ears.iter_mut().enumerate() {
                *ir = blend(&Heap::new(core.clone()), ir, &part(7 + i, ear)?, p.0, fs)?;
            }
        }
        ready.push(ears);
    }
    let taps = ready.iter().flatten().map(|c| c.length()).min().unwrap_or(0);
    if taps < 16 {
        return Err(error("Captured BRIR set too short."));
    }
    let floats = Float32Array::new_with_length(PATHS as u32 * taps);
    // The subwoofer uses the centre's pair.
    for (speaker, from) in [0, 1, 2, 2, 3, 4, 5, 6].into_iter().enumerate() {
        for (ear, ir) in ready[from].iter().enumerate() {
            floats.set(&ir.subarray(0, taps), (speaker * 2 + ear) as u32 * taps);
        }
    }
    let symmetric = shaping().0;
    if symmetric {
        let heap = Heap::new(core);
        let at = heap.put_f32(&floats);
        heap.run("prep_symmetrize", args![at, taps])?;
        floats.set(&heap.f32_view(at, floats.length() as usize), 0);
    }
    use_room(&floats, fs);
    let sofa = ash().get("loadedListenerSofa");
    let key = room_key();
    let speakers = J::object();
    let sectors = Some(ash().at("loadedRoomIr.sectors").len()).filter(|n| *n > 0).unwrap_or(7);
    for id in SPEAKERS {
        let (az, el) = direction(id);
        speakers.set(id, obj! { "azimDeg" => az, "elevDeg" => el, "sector" => data::sector(grid_azimuth(channel(id).f64("azimuthDeg")), sectors) as u32 });
    }
    let c = cfg();
    c.set("brirSetMeta", obj! {
        "key" => key.as_str(), "fs" => fs, "taps" => taps, "spaceId" => data::room_label(),
        "listenerName" => sofa.get("name").or(sofa.get("loadedListenerKey")).text(), "generatedAt" => js_sys::Date::now(),
        "spatialRes" => value_of("advSpatialRes").parse::<i32>().unwrap_or(0), "profile" => c.get("profile"), "centerSymmetrized" => symmetric,
        "exportScale" => made.get("exportScale"), "peakGlobal" => made.get("peakGlobal"),
        "fdeGainsDb" => obj! { "fl" => left, "fr" => right }, "dirsActual" => speakers,
    });
    c.set("source", "brir");
    persist::put("kv", STORE_KEY, &obj! { "key" => key, "fs" => fs, "taps" => taps, "data" => floats.buffer() }).await?;
    data::release_sectors(&ash().get("loadedRoomIr"));
    Ok(())
}

// --- Preparing and rendering ---

async fn prepare(floats: &Float32Array, taps: usize, fs: f64, rate: f64, key: String, room: bool) -> R<Prepared> {
    let mut taps = taps;
    let mut floats = floats.clone();
    if (fs - rate).abs() >= 1.0 {
        cores::init_ash().await;
        let path = |i: usize| cores::resample(&floats.subarray((i * taps) as u32, ((i + 1) * taps) as u32), fs, rate);
        let parts = (0..PATHS).map(path).collect::<R<Vec<_>>>()?;
        let n = parts[0].length();
        let all = Float32Array::new_with_length(PATHS as u32 * n);
        parts.iter().enumerate().for_each(|(i, p)| all.set(p, i as u32 * n));
        (floats, taps) = (all, n as usize);
    }
    let (symmetric, front, centre, diffuse) = shaping();
    let heap = Heap::new(ensure_core().await?);
    let (at, search) = (heap.put_f32(&floats), search_length(taps, rate) as u32);
    let n = taps as u32;
    if symmetric {
        heap.run("prep_symmetrize", args![at, n])?;
    }
    for (db, only_centre) in [(front, 0), (centre, 1)] {
        if db < -0.01 {
            heap.run("prep_direct_attenuation", args![at, n, search, db_gain(db), only_centre])?;
        }
    }
    if diffuse {
        heap.run("prep_tail_decorrelate", args![at, n, rate])?;
    }
    Ok(Prepared { floats: heap.read_f32(at, PATHS * taps), taps, rate, key, room })
}

/// The set of the source chosen, prepared for the context.
async fn prepared(rate: f64) -> R<Rc<Prepared>> {
    let test = TEST_PAIRS.with_borrow(Clone::clone);
    let room_set = if from_room() {
        restore().await;
        Some(room().ok_or_else(|| error("no room set — generate it first"))?)
    } else {
        None
    };
    let source = match &room_set {
        Some(_) => format!("brir:{}", cfg().at("brirSetMeta.key").text()),
        None if test.is_some() => format!("test|{}", directions_key()),
        None => {
            synth::want_loaded().await;
            format!("hrir:{}|{}", grid_key(&ash().get("loadedListenerSofa")), directions_key())
        }
    };
    let key = format!("{source}|{rate}|{:?}", shaping());
    if let Some(p) = PREPARED.with_borrow(|p| p.clone().filter(|p| p.key == key)) {
        return Ok(p);
    }
    let made = match (room_set, test) {
        (Some(set), _) => prepare(&set.floats, set.taps, set.fs, rate, key, true).await?,
        (_, Some(pairs)) => prepare(&pairs, HRIR_TAPS, 44100.0, rate, key, false).await?,
        _ => {
            let directions = SPEAKERS.map(|id| (channel(id).f64_or("azimuthDeg", 0.0), channel(id).f64_or("elevationDeg", 0.0)));
            prepare(&hrirs(&directions).await?, HRIR_TAPS, 44100.0, rate, key, false).await?
        }
    };
    let made = Rc::new(made);
    PREPARED.set(Some(made.clone()));
    show_peaks();
    Ok(made)
}

struct Render {
    floats: Float32Array,
    taps: usize,
    params: [f32; 128],
    collapsed: bool,
}

/// For stereo input the eight speakers are sums of left and right: two convolutions
/// give the same as eight, with routing, gains and delays inside.
fn render(set: &Prepared) -> R<Render> {
    let params = block(set.rate, set.taps);
    if cfg().get("collapsePaths").0 == false || exact() || multichannel() {
        return Ok(Render { floats: set.floats.clone(), taps: set.taps, params, collapsed: false });
    }
    let wide = |v: &[f32]| v.iter().map(|x| *x as f64).collect::<Vec<f64>>();
    let delays: Vec<f64> = (0..8).map(|s| (params[72 + s] + params[83 + s]) as f64).collect();
    // Room for the delays and for the subwoofer's filter to ring out.
    let tail = if params[64 + LFE] != 0.0 { round(0.050 * set.rate) as usize } else { 0 };
    let taps = set.taps + delays.iter().fold(0.0f64, |m, d| m.max(*d)).ceil() as usize + 1 + tail;
    let heap = Heap::new(core().ok_or_else(|| error("briq-surround core not loaded"))?);
    let input = heap.put_f32(&set.floats);
    let (matrix, gains, late) = (heap.put(&wide(&params[..64])), heap.put(&wide(&params[64..72])), heap.put(&delays));
    let lowpass = heap.put(&ash_core::analyzer::design_biquad_rbj(3, 120.0, 0.0, 0.7071, set.rate));
    let out = heap.alloc(4 * taps * 4);
    if heap.run("collapsed_render", args![input, set.taps as u32, matrix, gains, late, lowpass, tail as u32, out, taps as u32])? as usize != taps {
        return Err(error("briq-surround render failed"));
    }
    let floats = Float32Array::new_with_length((PATHS * taps) as u32);
    floats.set(&heap.f32_view(out, 4 * taps), 0);
    let mut p = params;
    p[..80].fill(0.0);
    p[83..91].fill(0.0);
    (p[0], p[9], p[64], p[65]) = (1.0, 1.0, 1.0, 1.0);
    p[82] = taps as f32;
    Ok(Render { floats, taps, params: p, collapsed: true })
}

fn stage_key(set: &Prepared, r: &Render) -> String {
    let routing = if r.collapsed { format!("{:?}", &block(set.rate, set.taps)[..96]) } else { String::new() };
    format!("{}|{}|{}|{routing}", set.key, r.collapsed, cfg().bool("efficientCore"))
}

// --- Stage ---

impl Stage {
    async fn new(ctx: &J, r: &Render, large: bool, key: String) -> R<Rc<Stage>> {
        briq::add_worklet(ctx).await?;
        let bytes = wasm_bytes(large).await?.call("slice", args![0]);
        let eight = || obj! { "channelCount" => 8, "channelCountMode" => "explicit", "channelInterpretation" => "discrete" };
        let options = eight();
        options.set("numberOfInputs", 1);
        options.set("numberOfOutputs", 1);
        options.set("outputChannelCount", crate::arr![2]);
        let node = win().get("AudioWorkletNode").construct(args![ctx, "briq-surround-processor", options])?;
        let input = win().get("GainNode").construct(args![ctx, eight()])?;
        let output = ctx.try_call("createGain", &[])?;
        input.call("connect", args![&node]);
        node.call("connect", args![&output]);
        let (tx, rx) = oneshot::channel::<Result<(), String>>();
        let tx = Cell::new(Some(tx));
        let loaded: Rc<RefCell<Vec<oneshot::Sender<()>>>> = Rc::default();
        let waiting = loaded.clone();
        let port = node.get("port");
        port.set("onmessage", function(move |[e, ..]| {
            let msg = e.get("data");
            let answer = |r| if let Some(tx) = tx.take() { let _ = tx.send(r); };
            match msg.str("type").as_str() {
                "ready" => answer(Ok(())),
                "initError" => answer(Err(msg.str("message"))),
                "irLoaded" => waiting.take().into_iter().for_each(|w| { let _ = w.send(()); }),
                "processingError" => stage_failed(&msg.str("message")),
                _ => {}
            }
            DONE
        }));
        port.call("postMessage", args![obj! { "type" => "init", "large" => large, "wasmBytes" => &bytes }, crate::arr![&bytes]]);
        match select(rx, Box::pin(sleep(4000))).await {
            Either::Left((Ok(Ok(())), _)) => {}
            Either::Left((Ok(Err(e)), _)) => return Err(error(&e)),
            _ => return Err(error("briq-surround processor init timeout")),
        }
        let stage = Rc::new(Stage { ctx: ctx.clone(), node, input, output, key, taps: r.taps, collapsed: r.collapsed, large, loaded });
        stage.send(r.params);
        let (tx, rx) = oneshot::channel();
        stage.loaded.borrow_mut().push(tx);
        let copy = r.floats.slice(0, r.floats.length());
        let port = stage.node.get("port");
        port.call("postMessage", args![obj! { "type" => "uploadIRs", "data" => &copy }, crate::arr![copy.buffer()]]);
        stage.send(r.params);
        port.call("postMessage", args![obj! { "type" => "loadIR" }]);
        select(rx, Box::pin(sleep(4000))).await;
        Ok(stage)
    }

    fn send(&self, params: [f32; 128]) {
        self.node.get("port").call("postMessage", args![obj! { "type" => "setParams", "data" => Float32Array::from(params.as_slice()) }]);
    }

    fn dispose(&self) {
        self.node.get("port").call("postMessage", args![obj! { "type" => "close" }]);
        self.node.get("port").set("onmessage", NULL);
        for n in [&self.input, &self.node, &self.output] {
            n.call("disconnect", &[]);
        }
    }
}

fn stage() -> Option<Rc<Stage>> {
    STAGE.with_borrow(Clone::clone)
}

fn stage_failed(why: &str) {
    toast(&format!("Virtual Surround stopped: {why}"), "error");
    spawn(async {
        set_enabled(false).await;
    });
}

/// Make or replace the stage for the current settings.
async fn build() -> R<()> {
    let lock = STAGE_LOCK.with(Rc::clone);
    let _one = lock.lock().await;
    let ctx = engine::ensure()?;
    let set = prepared(ctx.f64("sampleRate")).await?;
    let r = render(&set)?;
    let key = stage_key(&set, &r);
    if stage().is_some_and(|s| s.ctx == ctx && s.key == key) {
        return Ok(());
    }
    let new = Stage::new(&ctx, &r, cfg().bool("efficientCore"), key).await?;
    if !enabled() {
        new.dispose();
        return Ok(());
    }
    let old = STAGE.replace(Some(new));
    WIRED.set(None);
    sync_wiring();
    if let Some(old) = old {
        old.dispose();
    }
    Ok(())
}

/// For settings brought back enabled: there is no stage yet. Tried again half a minute
/// after a failure at the earliest.
pub fn ensure_stage() {
    let there = stage().is_some_and(|s| Some(&s.ctx) == ctx().as_ref()) && wired();
    if !enabled() || ctx().is_none() || there || mushra::active() || now() - FAILED_AT.get() < 30_000.0 {
        return;
    }
    FAILED_AT.set(now()); // also while this one runs
    spawn(async {
        match build().await {
            Ok(()) => {
                FAILED_AT.set(f64::NEG_INFINITY);
                calc::recalculate(true);
            }
            Err(e) => warn("Virtual Surround not started:", &e),
        }
        show_status();
    });
}

pub fn wired() -> bool {
    WIRED.with_borrow(Option::is_some)
}

/// Connect the inputs the stage takes to it, and all others to the main chain.
pub fn sync_wiring() {
    let e = engine();
    if ctx().is_none() || !e.bool("binauralBus") {
        return;
    }
    if stage().is_some_and(|s| Some(&s.ctx) != ctx().as_ref()) {
        if let Some(old) = STAGE.take() {
            old.dispose();
        }
        WIRED.set(None);
    }
    let stage = stage().filter(|_| enabled() && !mushra::active());
    let want = stage.as_ref().map(|_| [takes_files(), cfg().bool("live"), multichannel()]);
    if want != WIRED.with_borrow(|w| *w) {
        let takes = want.unwrap_or_default();
        if let Some(old) = self::stage() {
            old.output.call("disconnect", &[]);
        }
        for (bus, taken) in [("fileInputBus", takes[0]), ("liveInputBus", takes[1])] {
            let bus = e.get(bus);
            bus.call("disconnect", &[]);
            match &stage {
                Some(stage) if taken => {
                    // Multichannel modes take only their own file.
                    if !takes[2] {
                        bus.call("connect", args![&stage.input]);
                    }
                }
                _ => {
                    bus.call("connect", args![e.get("dspInputBus")]);
                    bus.call("connect", args![e.get("dryBypassGain")]);
                }
            }
        }
        if let Some(stage) = &stage {
            stage.output.call("connect", args![e.get("binauralBus")]);
        }
        engine::set_main_connected(!(stage.is_some() && takes[0] && takes[1] && !takes[2]));
        if !takes[2] {
            stop_file();
        } else if let (Some(gain), Some(stage)) = (FILE_GAIN.with_borrow(Clone::clone), &stage) {
            gain.call("disconnect", &[]);
            gain.call("connect", args![&stage.input]);
        }
        WIRED.set(want);
        spawn(engine::sync_binaural());
    }
    if want.is_some() {
        for name in ["audioDspChainSummary", "liveDspChainSummary"] {
            let text = id(name).str("textContent");
            if !text.contains("Virtual Surround") {
                text_of(name, &format!("{text} → Virtual Surround (WASM)"));
            }
        }
    }
}

/// Settings changed: new parameters at once if the stage can take them, else a new
/// stage after a moment.
fn update_soon() {
    let (Some(stage), Some(ctx)) = (stage(), ctx()) else { return };
    let set = PREPARED.with_borrow(Clone::clone);
    if let Some(set) = set.filter(|_| !stage.collapsed) {
        stage.send(block(ctx.f64("sampleRate"), set.taps));
    }
    UPDATE.set(Some(Timeout::new(250, || spawn(async {
        if enabled() {
            if let Err(e) = build().await {
                warn("Virtual Surround not updated:", &e);
            }
            show_status();
        }
    }))));
}

async fn set_enabled(on: bool) -> bool {
    if on && mushra::auditioning() {
        toast("Virtual Surround is unavailable during MUSHRA audition (experimental).", "warn");
        return false;
    }
    cfg().set("enabled", on);
    show_buttons();
    let mut ok = true;
    if on {
        DROP_CORE.set(None);
        migrate();
        set_status("Loading HRTF directions…");
        match build().await {
            Ok(()) => toast("Virtual Surround on (WASM).", "success"),
            Err(e) => {
                warn("Virtual Surround not started:", &e);
                toast(&format!("Virtual Surround unavailable: {}", message(&e)), "error");
                cfg().set("enabled", false);
                ok = false;
            }
        }
    }
    if !enabled() {
        // All of it can be made again.
        sync_wiring();
        if let Some(old) = STAGE.take() {
            old.dispose();
        }
        WIRED.set(None);
        GRID.set(None);
        ROOM.set(None);
        DROP_CORE.set(Some(Timeout::new(5_000, || {
            if !enabled() {
                CORE.set(None);
                cores::collect_soon();
            }
        })));
        forget_prepared();
        cores::collect_soon();
    }
    calc::recalculate(false);
    show_buttons();
    show_status();
    ok
}

/// Files and live input switch separately; the stage runs while either is on.
fn toggle_input(which: &'static str) {
    let c = cfg();
    let on = enabled();
    let (mut files, mut live) = (on && takes_files(), on && c.bool("live"));
    if which == "files" { files = !files } else { live = !live }
    let want = files || live;
    if want {
        c.set("files", files);
        c.set("live", live);
    }
    if want != on {
        return spawn(async move {
            set_enabled(want).await;
        });
    }
    sync_wiring();
    show_buttons();
    show_status();
}

// --- Multichannel file ---

pub fn sync_player_volume(linear: f64) {
    if let Some(gain) = FILE_GAIN.with_borrow(Clone::clone) {
        super::engine::glide(&gain, linear, 0.01);
    }
}

pub fn stop_file() {
    if let Some(node) = FILE_NODE.take() {
        node.call("stop", &[]);
        node.call("disconnect", &[]);
    }
    if let Some(gain) = FILE_GAIN.take() {
        gain.call("disconnect", &[]);
    }
}

async fn load_file(file: J) {
    let read = async {
        let bytes = file.ask("arrayBuffer", &[]).await?;
        engine::ensure()?.ask("decodeAudioData", args![bytes]).await
    };
    match read.await {
        Ok(audio) => {
            let channels = audio.f64("numberOfChannels");
            text_of("upmix71McMeta", &format!("{} · {channels}ch · {} Hz · {}s", file.str("name"), audio.f64("sampleRate"), fix(audio.f64("duration"), 1)));
            FILE.set(Some(audio));
            toast(&format!("Multichannel file loaded: {channels}ch"), "success");
        }
        Err(e) => toast(&format!("Multichannel decode failed: {}", message(&e)), "error"),
    }
    show_status();
}

async fn play_file() {
    if !multichannel() {
        return toast("Multichannel playback requires a 5.1/7.1/downmix mode (stereo modes use the main player).", "warn");
    }
    let Some(audio) = FILE.with_borrow(Clone::clone) else { return toast("Load a multichannel file first.", "warn") };
    if !enabled() && !set_enabled(true).await {
        return;
    }
    stop_file();
    let (Some(ctx), Some(stage)) = (ctx(), stage()) else { return toast("Surround stage not ready.", "warn") };
    let node = ctx.call("createBufferSource", &[]);
    node.set("buffer", audio);
    node.set("loop", true);
    let gain = ctx.call("createGain", &[]);
    let (db, muted) = super::controls::player_volume();
    gain.get("gain").set("value", if muted { 0.0 } else { super::engine::db_gain(db) });
    node.call("connect", args![&gain]);
    gain.call("connect", args![&stage.input]);
    node.call("start", args![0]);
    FILE_NODE.set(Some(node));
    FILE_GAIN.set(Some(gain));
    show_status();
}

// --- Graph ---

/// Spectra of the 16 paths on the graph's grid; `None` until the cores are loaded.
fn spectra(set: &RoomSet) -> Option<Rc<Spectra>> {
    let window = state().str("brirTimeWindow");
    let (symmetric, front, centre, _) = shaping();
    let key = format!("{}|{window}|{symmetric}|{front}|{centre}", cfg().at("brirSetMeta.key").text());
    if let Some(s) = SPECTRA.with_borrow(|s| s.clone().filter(|s| s.key == key)) {
        return Some(s);
    }
    let (Some(ash), Some(core)) = (cores::ash(), core()) else {
        spawn(async {
            if cores::init_ash().await.is_some() && ensure_core().await.is_ok() {
                calc::recalculate(true);
            }
        });
        return None;
    };
    let taps = set.taps;
    let mode = match window.as_str() { "20ms" => 1, "50ms" => 2, _ => 0 };
    let shape = Heap::new(core);
    let at = shape.put_f32(&set.floats);
    let path = |i: usize| at + (i * taps * 4) as u32;
    if mode != 0 {
        let (mut input, mut output) = (vec![0.0; taps], vec![0.0; taps]);
        for i in 0..PATHS {
            shape.f32_view(path(i), taps).copy_to(&mut input);
            ash_core::analyzer::apply_auditory_window(&input, set.fs, mode, &mut output);
            shape.f32_view(path(i), taps).copy_from(&output);
        }
    }
    if symmetric {
        shape.run("prep_symmetrize", args![at, taps as u32]).ok()?;
    }
    for (db, only_centre) in [(front, 0), (centre, 1)] {
        if db < -0.01 {
            shape.run("prep_direct_attenuation", args![at, taps as u32, search_length(taps, set.fs) as u32, db_gain(db), only_centre]).ok()?;
        }
    }
    const N: usize = GRID_SIZE;
    let heap = Heap::new(ash);
    let input = heap.alloc(4 * taps * 4);
    let (freqs, out) = (heap.put(grid()), heap.alloc(12 * N * 4));
    let fft = (2 * taps).next_power_of_two().max(65536);
    let mut paths = Vec::with_capacity(PATHS);
    for four in 0..4 {
        heap.f32_view(input, 4 * taps).set(&shape.f32_view(path(four * 4), 4 * taps), 0);
        let ch = [0, 1, 2, 3].map(|c| input + (c * taps * 4) as u32);
        heap.run("analyze_spectra_windowed", args![ch[0], ch[1], ch[2], ch[3], taps as u32, fft as u32, set.fs, freqs, N as u32, 0, out]).ok()?;
        for c in 0..4 {
            paths.push([0, 1, 2].map(|part| Float64Array::new(&heap.f32_view(out + ((c * 3 + part) * N * 4) as u32, N)).to_vec()));
        }
    }
    if symmetric {
        // One response at both ears: its power is that of its complex value.
        for [re, im, power] in &mut paths[4..6] {
            power.iter_mut().zip(re.iter().zip(im.iter())).for_each(|(p, (a, b))| *p = a * a + b * b);
        }
    }
    cores::renew_ash_soon();
    let made = Rc::new(Spectra { key, paths });
    SPECTRA.set(Some(made.clone()));
    Some(made)
}

fn add(sum: &mut [f64], values: &[f64], w: f64) {
    sum.iter_mut().zip(values).for_each(|(s, v)| *s += w * v);
}

fn norm_1k(power: impl Fn(usize) -> f64) -> f64 {
    let near: Vec<usize> = (0..GRID_SIZE).filter(|&i| (891.0..=1122.0).contains(&grid()[i])).collect();
    let mean = near.iter().map(|&i| power(i)).sum::<f64>() / near.len().max(1) as f64;
    if state().bool("brirNorm1k") && mean > 1e-24 { 1.0 / mean } else { 1.0 }
}

/// What the graph shows for the room set: the speakers summed at each ear as the graph's
/// summing mode says.
pub fn aggregate() -> Option<Rc<Aggregate>> {
    let set = room().filter(|_| enabled())?;
    let s = spectra(&set)?;
    let summing = state().str("brirSumMode");
    let p = block(set.fs, set.taps);
    let key = format!("{}|{summing}|{}|{:?}", s.key, state().bool("brirNorm1k"), &p[..72]);
    if let Some(a) = AGGREGATE.with_borrow(|a| a.clone().filter(|a| a.key == key)) {
        return Some(a);
    }
    const N: usize = GRID_SIZE;
    let lowpass = ash_core::analyzer::design_biquad_rbj(3, 120.0, 0.0, 0.7071, set.fs);
    let [mut low_re, mut low_im, mut low_power] = [0; 3].map(|_| vec![0.0; N]);
    ash_core::analyzer::eval_biquad_complex_freqs(&lowpass, grid(), set.fs, &mut low_re, &mut low_im, &mut low_power);
    let gain = |s: usize| p[64 + s] as f64;
    let weight = |s: usize, slot: usize| gain(s) * p[s * 8 + slot] as f64;
    let mut ears = [vec![0.0; N], vec![0.0; N]];
    for (ear, sum) in ears.iter_mut().enumerate() {
        if summing == "coherent" {
            for slot in 0..8 {
                let (mut re, mut im) = (vec![0.0; N], vec![0.0; N]);
                for sp in (0..8).filter(|&sp| weight(sp, slot) != 0.0) {
                    let ([a, b, _], w) = (&s.paths[sp * 2 + ear], weight(sp, slot));
                    if sp == LFE {
                        for i in 0..N {
                            re[i] += w * (low_re[i] * a[i] - low_im[i] * b[i]);
                            im[i] += w * (low_re[i] * b[i] + low_im[i] * a[i]);
                        }
                    } else {
                        add(&mut re, a, w);
                        add(&mut im, b, w);
                    }
                }
                sum.iter_mut().zip(re.iter().zip(&im)).for_each(|(s, (a, b))| *s += a * a + b * b);
            }
            continue;
        }
        for sp in 0..8 {
            // Left speakers are 0, 4, 6; the centre counts for both ears.
            let same_side = sp == 2 || (sp != LFE && (sp % 2 == ear) == (sp < 2 || sp > 3));
            let w: f64 = (0..8).map(|slot| weight(sp, slot).powi(2)).sum();
            if w == 0.0 || (summing == "ipsi" && !same_side) {
                continue;
            }
            let power = &s.paths[sp * 2 + ear][2];
            if sp == LFE {
                sum.iter_mut().zip(power.iter().zip(&low_power)).for_each(|(s, (v, l))| *s += w * l * v);
            } else {
                add(sum, power, w);
            }
        }
    }
    let [left, right] = ears;
    let norm = norm_1k(|i| 0.5 * (left[i] + right[i]));
    let mut mean = vec![0.0; N];
    // The subwoofer's pair is the centre's.
    let active: Vec<usize> = (0..8).filter(|&sp| sp != LFE && gain(sp) != 0.0).collect();
    for &sp in &active {
        for ear in 0..2 {
            add(&mut mean, &s.paths[sp * 2 + ear][2], 0.5 / active.len() as f64);
        }
    }
    let mean_norm = if active.is_empty() { 1.0 } else { norm_1k(|i| mean[i]) };
    let made = Rc::new(Aggregate { key, left, right, norm, mean, mean_norm });
    AGGREGATE.set(Some(made.clone()));
    Some(made)
}

// --- Panel ---

fn set_status(text: &str) {
    if id("upmix71StatusLine").str("textContent") != text {
        text_of("upmix71StatusLine", text);
    }
}

fn describe_source() -> String {
    let c = cfg();
    let meta = c.get("brirSetMeta");
    if from_room() {
        if !meta.truthy() || room().is_none() && enabled() {
            return "no room set loaded — generate below".into();
        }
        let old = room().is_some() && room_key() != meta.str("key");
        return format!("room BRIR {} × {}{}", meta.str("spaceId"), meta.str("listenerName"), if old { " · settings changed — regenerate to update" } else { "" });
    }
    let sofa = ash().get("loadedListenerSofa");
    if sofa.truthy() {
        sofa.get("name").or("ASH listener".into()).text()
    } else if synth::wanted() {
        "no listener loaded".into()
    } else {
        "listener loads on first use".into()
    }
}

pub fn show_status() {
    let c = cfg();
    let mut notes = String::new();
    if !from_room() {
        notes += " · HRIR preview (not E-APO exact)";
    }
    let (_, front, centre, diffuse) = shaping();
    if front < -0.01 {
        notes += &format!(" · fronts direct {} dB", fix(front, 1));
    }
    if centre < -0.01 {
        notes += &format!(" · center pull-back {} dB", fix(-centre, 1));
    }
    if has_lfe() && !channel("LFE").bool("muted") {
        notes += " · LFE on";
    }
    if diffuse {
        notes += " · tails decorrelated";
    }
    if let Some(stage) = stage().filter(|_| enabled()) {
        notes += if stage.collapsed { " · collapsed paths" } else { "" };
        notes += if stage.large { " · 512-core" } else { " · 128-core" };
    }
    if from_room() && c.bool("brirSetMeta") {
        let silent = outside_grid(c.at("brirSetMeta.spatialRes").0.as_f64().unwrap_or(2.0) as i32);
        if !silent.is_empty() {
            notes += &format!(" · outside post grid (silent): {}", silent.join(","));
        }
    }
    if multichannel() {
        notes += if FILE_NODE.with_borrow(Option::is_some) { " · MC file playing" } else { " · MC mode: load a 5.1/7.1 file (main player bypassed)" };
    }
    let inputs = match (enabled(), takes_files(), c.bool("live")) {
        (false, ..) => "",
        (_, true, true) => " · WASM · files and live input",
        (_, false, true) => " · WASM · live input",
        _ => " · WASM · files",
    };
    set_status(&format!("HRTF: {}{inputs} · {}/{}{notes}", describe_source(), mode(), c.str("profile")));

    let on = enabled();
    text_of("sumSurroundBadge", if on { "ON" } else { "OFF" });
    id("sumSurroundBadge").set("className", if on {
        "lg-pill px-2 py-0.5 text-[10px] bg-emerald-400/20 text-emerald-200 border-emerald-300/35"
    } else {
        "lg-pill px-2 py-0.5 text-[10px] bg-slate-500/25 text-slate-300"
    });
    text_of("sumSurroundBody", &match (on, from_room(), room()) {
        (false, ..) => "Enable Virtual Surround to sum its BRIR set into the graph (diffuse-field average, Ear Summation above).".into(),
        (_, true, Some(set)) => format!("Room set: {} × {} · {} taps @{} kHz · WASM. Graph: diffuse-field average of all paths ({}; toggle “Surround DF”).",
            c.at("brirSetMeta.spaceId").text(), c.at("brirSetMeta.listenerName").text(), set.taps, fix(set.fs / 1000.0, 1), state().str("brirSumMode")),
        (_, true, None) => "No room BRIR set loaded — graph is pre-upmix stereo. Generate the set in the Virtual Surround card.".into(),
        _ => "Anechoic HRIR preview · WASM. Generate a room BRIR set for the diffuse-field graph.".into(),
    });
}

/// Speakers in directions upstream does not equalize at this spatial resolution.
fn outside_grid(resolution: i32) -> Vec<&'static str> {
    SPEAKERS.into_iter().filter(|id| !channel(id).bool("muted")).filter(|id| {
        let (az, el) = direction(id);
        let ring = (az % 15.0 == 0.0) || matches!(az as i32, 5 | 20 | 25 | 35 | 40 | 320 | 325 | 335 | 340 | 355);
        match resolution {
            2 => false,
            1 => !(ring && (el % 15.0 == 0.0 && el.abs() <= 45.0 || el.abs() <= 10.0)),
            _ => !(ring && el % 15.0 == 0.0 && el.abs() <= 30.0),
        }
    }).collect()
}

fn show_buttons() {
    let label = |on: bool| format!("Virtual Surround: {}", if on { "ON" } else { "OFF" });
    let (files, live) = (enabled() && takes_files(), enabled() && cfg().bool("live"));
    text_of("upmix71EnableBtn", &label(files));
    id("upmix71EnableBtn").set("className", format!("lg-btn w-full px-3 py-2 text-xs font-semibold {}", if files { "lg-btn-emerald" } else { "text-slate-200" }));
    text_of("upmix71LiveToggleBtn", &label(live));
    id("upmix71LiveToggleBtn").class("lg-btn-emerald", live);
    id("upmix71LiveToggleBtn").class("text-slate-300", !live);
}

fn show_peaks() {
    let preamp = preamp_db();
    for (name, layout) in [("upmix71Peak20", "2.0"), ("upmix71Peak51", "5.1"), ("upmix71Peak71", "7.1")] {
        text_of(name, &signed(peak_db(layout) + preamp, 1));
    }
    let rate = ctx().map_or_else(sample_rate, |c| c.f64("sampleRate"));
    for (name, key) in [("upmix71SideDelayMs", "sideDelaySamples"), ("upmix71RearDelayMs", "rearDelaySamples")] {
        text_of(name, &format!("{} ms", fix(cfg().f64_or(key, 0.0) * 1000.0 / rate, 2)));
    }
    let input = id("upmix71PreampInput");
    if cfg().str("autoPreampMode") != "off" && doc().get("activeElement") != input {
        input.set("value", fix(preamp, 1));
    }
}

fn speaker_label(id: &str) -> &str {
    match id { "FL" => "L", "FR" => "R", other => other }
}

fn angle_option(v: i32) -> String {
    format!(r#"<option value="{v}">{}{v}</option>"#, if v > 0 { "+" } else { "" })
}

/// What a speaker's azimuth or elevation select offers.
fn angles(select: &str) -> Option<std::iter::StepBy<std::ops::RangeInclusive<i32>>> {
    if select.starts_with("upmix71Az_") {
        Some((-180..=175).step_by(5))
    } else if select.starts_with("upmix71El_") {
        Some((-60..=60).step_by(5))
    } else {
        None
    }
}

pub fn is_angle(select: &str) -> bool {
    angles(select).is_some()
}

/// These 16 selects have 776 options, and every one of them costs the page a few
/// elements of Chrome's own. So a select has only its value until it is used.
pub fn show_angle(name: &str, v: &J) {
    let (el, text) = (id(name), js_string(&v.0));
    if el.str("value") == text {
        return;
    }
    let known = angles(name).into_iter().flatten().find(|a| a.to_string() == text);
    if let Some(angle) = known.filter(|_| el.get("options").len() == 1) {
        el.set("innerHTML", angle_option(angle));
    }
    el.set("value", text);
}

fn offer_angles(e: &J) {
    let el = e.get("target");
    let Some(all) = angles(&el.str("id")).filter(|_| el.get("options").len() == 1) else { return };
    let value = el.str("value");
    el.set("innerHTML", all.map(angle_option).collect::<String>());
    el.set("value", value);
}

fn build_rows() {
    let only = angle_option(0);
    let row = |id: &str| {
        // The subwoofer has the centre's place.
        let (fixed, hint) = if id == "LFE" {
            ("disabled", r#" title="Enhanced only: 120 Hz lowpassed bass through the center pair. In true modes, muting falls back to upstream C+SUB.""#)
        } else {
            ("", "")
        };
        format!(
            r#"<tr class="border-b border-white/5" data-upmix71-row="{id}"><td class="py-1 pr-2 font-mono text-slate-100">{}</td><td class="py-1 pr-2"><button type="button" class="upmix71MuteBtn lg-btn px-2 py-0.5 text-[10px] font-mono" data-spk="{id}" aria-pressed="false" title="Mute {id}">M</button></td><td class="py-1 pr-2"><input id="upmix71Gain_{id}" type="number" step="0.5" min="-100" max="20" class="lg-input w-full min-w-0 px-1.5 py-1 text-right font-mono text-[11px]"{hint} /></td><td class="py-1 pr-2"><select id="upmix71El_{id}" class="lg-input w-full min-w-0 px-1.5 py-1 font-mono text-[11px]" {fixed}>{only}</select></td><td class="py-1"><select id="upmix71Az_{id}" class="lg-input w-full min-w-0 px-1.5 py-1 font-mono text-[11px]" {fixed}>{only}</select></td></tr>"#,
            speaker_label(id)
        )
    };
    let rows = |ids: &[&str]| ids.iter().map(|id| row(id)).collect::<String>();
    // Beside the diagram on the speakers' own sides.
    id("upmix71ChannelRowsL").set("innerHTML", rows(&["FL", "C", "LFE", "SL", "RL"]));
    id("upmix71ChannelRowsR").set("innerHTML", rows(&["FR", "SR", "RR"]));
}

fn draw_diagram() {
    let mut svg = String::from(r##"<svg width="340" height="340" viewBox="0 0 220 220" style="width:100%;max-width:340px;height:auto"><circle cx="110" cy="110" r="80" fill="none" stroke="#475569" stroke-width="1.5"/><ellipse cx="110" cy="110" rx="13" ry="17" fill="#94a3b8"/>"##);
    let small = cfg().str("layout") == "5.1";
    for id in SPEAKERS {
        let ch = channel(id);
        let (sin, cos) = ch.f64_or("azimuthDeg", 0.0).to_radians().sin_cos();
        let r = if id == "LFE" { 50.0 } else { 80.0 };
        let (x, y) = (110.0 + r * sin, 110.0 - r * cos);
        let silent = ch.bool("muted") || (id == "LFE" && !has_lfe()) || (small && (id == "RL" || id == "RR"));
        svg += &format!(
            r##"<g opacity="{}"><rect x="{:.1}" y="{:.1}" width="28" height="20" rx="4" fill="#1e293b" stroke="#64748b"/><text x="{x:.1}" y="{:.1}" text-anchor="middle" font-size="10" fill="#e2e8f0" font-family="-apple-system, system-ui, sans-serif">{}</text></g>"##,
            if silent { 0.35 } else { 1.0 }, x - 14.0, y - 10.0, y + 4.0, speaker_label(id)
        );
    }
    id("upmix71Diagram").set("innerHTML", svg + "</svg>");
}

fn mute_button(speaker: &str) -> J {
    doc().find(&format!(".upmix71MuteBtn[data-spk=\"{speaker}\"]"))
}

pub fn sync_panel() {
    migrate();
    let c = cfg();
    let show = |name: &str, v: J| {
        let (el, text) = (id(name), js_string(&v.0));
        if el.str("value") != text {
            el.set("value", text);
        }
    };
    show("upmix71SourceSelect", if from_room() { "brir" } else { "hrir" }.into());
    let meta = c.get("brirSetMeta");
    text_of("upmix71BrirMeta", &if meta.truthy() {
        format!("Room set: {} × {} · {} taps @{} kHz", meta.str("spaceId"), meta.str("listenerName"), meta.f64("taps"), fix(meta.f64("fs") / 1000.0, 1))
    } else {
        "No room set generated yet.".into()
    });
    for (name, key) in [("upmix71LayoutSelect", "mode"), ("upmix71MethodSelect", "method"), ("upmix71SideDelayInput", "sideDelaySamples"),
        ("upmix71RearDelayInput", "rearDelaySamples"), ("upmix71ProfileSelect", "profile"), ("upmix71FrontDirectInput", "frontDirectDb")] {
        show(name, c.get(key));
    }
    text_of("upmix71FrontDirectVal", &format!("{} dB", fix(c.f64_or("frontDirectDb", 0.0), 1)));
    let pull = (-c.f64_or("centerDirectDb", 0.0)).max(0.0);
    show("upmix71CenterDirectInput", pull.into());
    text_of("upmix71CenterDirectVal", &format!("{} dB", fix(pull, 1)));
    id("upmix71CenterDirectInput").set("disabled", exact());
    for (name, key) in [("upmix71DecorrelateCheck", "decorrelateTail"), ("upmix71CollapseCheck", "collapsePaths"), ("upmix71EfficientCheck", "efficientCore")] {
        id(name).set("checked", c.bool(key));
    }
    show("upmix71LayoutPresetSelect", preset_name().into());
    let auto = c.str("autoPreampMode");
    let manual = auto == "off";
    show("upmix71AutoModeSelect", if manual { "all" } else { &auto }.into());
    if manual {
        show("upmix71PreampInput", c.get("preampDb"));
    }
    id("upmix71AutoPreampCheck").set("checked", !manual);
    id("upmix71AutoModeSelect").set("disabled", manual);
    let upmix = matches!(mode().as_str(), "upmix71" | "upmix51");
    for name in ["upmix71MethodSelect", "upmix71SideDelayInput", "upmix71RearDelayInput"] {
        id(name).set("disabled", !upmix);
    }
    for speaker in SPEAKERS {
        let ch = channel(speaker);
        show(&format!("upmix71Gain_{speaker}"), ch.get("gainDb"));
        show_angle(&format!("upmix71Az_{speaker}"), &ch.get("azimuthDeg"));
        show_angle(&format!("upmix71El_{speaker}"), &ch.get("elevationDeg"));
        let button = mute_button(speaker);
        let muted = ch.bool("muted");
        button.call("setAttribute", args!["aria-pressed", if muted { "true" } else { "false" }]);
        button.class("lg-btn-rose", muted);
    }
    id("upmix71Gain_LFE").set("disabled", !has_lfe());
    mute_button("LFE").set("disabled", !has_lfe());
    doc().find("[data-upmix71-row=\"LFE\"]").class("opacity-50", !has_lfe());
    show_buttons();
    show_peaks();
    draw_diagram();
    show_status();
}

/// Take the panel's values over.
fn read_panel() {
    let c = cfg();
    let number = |name: &str, lo: f64, hi: f64, d: f64| {
        let v = parse_float(&value_of(name));
        if v.is_finite() { v.clamp(lo, hi) } else { d }
    };
    let mode = value_of("upmix71LayoutSelect");
    if params::MODES.contains(&mode.as_str()) {
        c.set("layout", params::layout_of_mode(&mode));
        c.set("mode", mode);
    }
    let profile = value_of("upmix71ProfileSelect");
    if profile != c.str("profile") && !profile.is_empty() {
        c.set("centerSymmetrize", profile == "enhanced");
        c.set("profile", profile);
    }
    for (name, key) in [("upmix71DecorrelateCheck", "decorrelateTail"), ("upmix71CollapseCheck", "collapsePaths"), ("upmix71EfficientCheck", "efficientCore")] {
        c.set(key, checked(name));
    }
    c.set("frontDirectDb", number("upmix71FrontDirectInput", -12.0, 0.0, 0.0));
    c.set("centerDirectDb", 0.0 - number("upmix71CenterDirectInput", 0.0, 18.0, 0.0));
    c.set("method", value_of("upmix71MethodSelect"));
    c.set("sideDelaySamples", round(number("upmix71SideDelayInput", 0.0, 512.0, 0.0)));
    c.set("rearDelaySamples", round(number("upmix71RearDelayInput", 0.0, 512.0, 10.0)));
    let auto = checked("upmix71AutoPreampCheck");
    let was_auto = c.str("autoPreampMode") != "off";
    c.set("autoPreamp", auto);
    c.set("autoPreampMode", if auto { value_of("upmix71AutoModeSelect") } else { "off".into() });
    // While automatic, the field shows the result.
    if !auto && !was_auto {
        c.set("preampDb", number("upmix71PreampInput", -100.0, 20.0, 0.0));
    }
    for speaker in SPEAKERS {
        let ch = channel(speaker);
        ch.set("gainDb", number(&format!("upmix71Gain_{speaker}"), -100.0, 20.0, 0.0));
        ch.set("azimuthDeg", number(&format!("upmix71Az_{speaker}"), -180.0, 180.0, 0.0));
        ch.set("elevationDeg", number(&format!("upmix71El_{speaker}"), -60.0, 60.0, 0.0));
    }
}

fn changed() {
    sync_panel();
    sync_wiring();
    update_soon();
    if enabled() {
        calc::recalculate(true);
    }
}

/// Speakers and the settings that go with them. The first is fitted to the stereo
/// image of a pair of real speakers; the others keep the reference's settings.
fn preset(name: &str) -> Option<Value> {
    let place = |front: i32, side: i32, muted: [bool; 8], gains: [i32; 8]| {
        let az = [-front, front, 0, 0, -side, side, -135, 135];
        Value::Object(SPEAKERS.iter().enumerate().map(|(i, id)| {
            (id.to_string(), json!({ "gainDb": gains[i], "muted": muted[i], "azimuthDeg": az[i], "elevationDeg": 0 }))
        }).collect())
    };
    let sub = [false, false, false, true, false, false, false, false];
    let small = [false, false, false, true, false, false, true, true];
    let make = |mode: &str, method: &str, front_db: i32, channels: Value| json!({
        "mode": mode, "layout": params::layout_of_mode(mode), "method": method, "profile": "enhanced", "centerSymmetrize": true,
        "frontDirectDb": front_db, "centerDirectDb": 0, "decorrelateTail": true, "sideDelaySamples": 0, "rearDelaySamples": 10, "channels": channels,
    });
    Some(match name {
        "tslike" => make("upmix71", "A", -3, place(30, 90, sub, [0, 0, 0, 0, -9, -9, -9, -9])),
        "reference" => make("upmix71", "B", 0, place(30, 90, sub, [0; 8])),
        "itu51" => make("upmix51", "B", 0, place(30, 120, small, [0; 8])),
        "wide" => make("upmix71", "B", 0, place(45, 90, sub, [0; 8])),
        "narrow" => make("upmix71", "B", 0, place(20, 90, sub, [0; 8])),
        _ => return None,
    })
}

/// The preset the settings are, "" if none. Only the first is told by all its settings,
/// the others by mode and speakers.
fn preset_name() -> &'static str {
    let same = |a: &J, b: &Value| match b {
        Value::Bool(b) => a.truthy() == *b,
        Value::Number(n) => a.f64_or("", a.0.as_f64().unwrap_or(0.0)) == n.as_f64().unwrap_or(f64::NAN),
        _ => a.text() == b.as_str().unwrap_or(""),
    };
    let c = cfg();
    ["tslike", "reference", "itu51", "wide", "narrow"].into_iter().find(|name| {
        let p = preset(name).unwrap_or_default();
        let all = *name == "tslike";
        p.as_object().into_iter().flatten().all(|(key, v)| key == "channels" || (!all && key != "mode") || same(&c.get(key), v))
            && SPEAKERS.iter().all(|id| p["channels"][id].as_object().into_iter().flatten().all(|(key, v)| (!all && key == "gainDb") || same(&channel(id).get(key), v)))
    }).unwrap_or("")
}

fn apply_preset(name: &str) -> bool {
    let Some(p) = preset(name) else { return false };
    let before = directions_key();
    for (key, v) in p.as_object().into_iter().flatten() {
        cfg().set(key, from_value(v));
    }
    changed();
    if from_room() && before != directions_key() {
        toast("Layout preset applied — regenerate the surround BRIR set for the new directions.", "warn");
    }
    true
}

/// Delay the speakers so that their first arrivals are in step.
async fn calibrate() {
    let run = async {
        let set = prepared(engine::ensure()?.f64("sampleRate")).await?;
        let heap = Heap::new(ensure_core().await?);
        let (input, peaks, trims) = (heap.put_f32(&set.floats), heap.alloc(64), heap.alloc(64));
        let median = heap.run("calib_trims", args![input, set.taps as u32, search_length(set.taps, set.rate) as u32, peaks, trims])?;
        R::Ok((median, heap.read_f64(trims, 8).to_vec()))
    };
    match run.await {
        Ok((median, trims)) => {
            cfg().set("calibDelays", trims.iter().map(|&t| t.into()).collect::<J>());
            changed();
            let list = trims.iter().map(|&t| fix(t, 1)).collect::<Vec<_>>().join(", ");
            toast(&format!("Speaker timing aligned. Median first arrival: {} samples; added delays: {list} samples.", fix(median, 1)), "success");
        }
        Err(e) => toast(&format!("Calibration failed: {}", message(&e)), "error"),
    }
}

async fn generate_shown() {
    let button = id("upmix71GenerateBtn");
    button.set("disabled", true);
    let show = |share: f64, label: &str| {
        let percent = format!("{}%", round(share * 100.0));
        id("upmix71GenProgressBar").get("style").set("width", percent.as_str());
        text_of("upmix71GenProgressPct", &percent);
        text_of("upmix71GenProgressLabel", label);
        set_status(label);
    };
    id("upmix71GenProgressWrap").class("hidden", false);
    show(0.0, "Generating room BRIR set…");
    match generate(Rc::new(show)).await {
        Ok(()) => {
            toast("Virtual Surround room BRIR set ready.", "success");
            if enabled() {
                if let Err(e) = build().await {
                    warn("Virtual Surround not updated:", &e);
                }
                calc::recalculate(true);
            }
        }
        Err(e) => {
            warn("Room set not generated:", &e);
            toast(&format!("7.1 BRIR generation failed: {}", message(&e)), "error");
        }
    }
    id("upmix71GenProgressWrap").class("hidden", true);
    button.set("disabled", false);
    sync_panel();
}

async fn change_source() {
    cfg().set("source", value_of("upmix71SourceSelect"));
    PREPARED.set(None);
    if from_room() && !restore().await {
        toast("No room BRIR set available — generate one below or switch back to HRIR.", "warn");
    }
    if enabled() {
        if let Err(e) = build().await {
            toast(&format!("Virtual Surround unavailable: {}", message(&e)), "warn");
            set_enabled(false).await;
        }
        calc::recalculate(true);
    }
    sync_panel();
}

fn reset() {
    for (key, v) in super::state::surround_defaults().as_object().into_iter().flatten() {
        if !["enabled", "files", "live", "source", "brirSetMeta"].contains(&key.as_str()) {
            cfg().set(key, from_value(v));
        }
    }
    cfg().set("preampDb", 0);
    changed();
    toast("Virtual Surround reset to reference defaults.", "success");
}

/// Called every 2 s by the consolidated 1 Hz tick in `live_island.rs`.
pub fn tick_2s() {
    if enabled() && !doc().bool("hidden") {
        ensure_stage();
        show_status();
    }
}

/// After an undo or a restored session.
pub fn restored() {
    sync_panel();
    if enabled() && from_room() && room().is_none() {
        spawn(async {
            if restore().await {
                calc::recalculate(true);
                sync_panel();
            }
            ensure_stage();
        });
    } else {
        ensure_stage();
        update_soon();
    }
}

pub fn init() {
    build_rows();
    let panel = id("upmix71Panel");
    for kind in ["pointerdown", "focusin"] {
        panel.on_capture(kind, |e| offer_angles(&e));
    }
    // A select fires both; the second then changes nothing.
    for kind in ["input", "change"] {
        panel.on(kind, |e| match e.at("target.id").text().as_str() {
            "upmix71LayoutPresetSelect" => {
                let name = value_of("upmix71LayoutPresetSelect");
                if name != preset_name() {
                    apply_preset(&name);
                }
            }
            "upmix71SourceSelect" | "upmix71McFileInput" => {}
            _ => {
                let before = cfg().json();
                read_panel();
                if cfg().json() != before {
                    changed();
                }
            }
        });
    }
    panel.on("click", |e| {
        let speaker = e.get("target").call("closest", args![".upmix71MuteBtn"]).at("dataset.spk").text();
        if !speaker.is_empty() {
            channel(&speaker).set("muted", !channel(&speaker).bool("muted"));
            changed();
        }
    });
    id("upmix71EnableBtn").on("click", |_| toggle_input("files"));
    id("upmix71LiveToggleBtn").on("click", |_| toggle_input("live"));
    super::files::file_input("upmix71McFileInput", |files| spawn(load_file(files.idx(0))));
    id("upmix71McPlayBtn").on("click", |_| spawn(play_file()));
    id("upmix71McStopBtn").on("click", |_| {
        stop_file();
        show_status();
    });
    id("upmix71CalibrateBtn").on("click", |_| spawn(calibrate()));
    id("upmix71SourceSelect").on("change", |_| spawn(change_source()));
    id("upmix71GenerateBtn").on("click", |_| spawn(generate_shown()));
    id("upmix71ResetBtn").on("click", |_| reset());
    for name in ["ashListenerSelect", "ashDatasetSelect", "ashListenerTypeSelect", "ashDirCorrectionSelect"] {
        id(name).on("change", |_| if !super::undo::paused() { listener_changed() });
    }
    sync_panel();
    // 2 s status refresh is driven by the consolidated tick in `live_island.rs`.

    expose("upmix71StageBackend", |_| Ok(if stage().is_some() { "WASM".into() } else { wasm_bindgen::JsValue::NULL }));
    expose("isUpmix71Wired", |_| Ok(wired().into()));
    expose("stopUpmix71McTransport", |_| {
        stop_file();
        DONE
    });
    expose_async("setUpmix71Enabled", |[on, ..]| async move { Ok(set_enabled(on.truthy()).await.into()) });
    expose("setUpmix71BrirSetData", |[floats, fs, ..]| {
        use_room(&Float32Array::new(&floats.0), fs.num());
        DONE
    });
    expose("syncUpmix71PanelFromState", |_| {
        sync_panel();
        DONE
    });
    // Tests.
    let block_js = |rate: f64, taps: usize| Float32Array::from(block(rate, taps).as_slice());
    win().set("__upmix71", obj! {
        "computeParams" => function(move |[rate, taps, ..]| Ok(block_js(rate.num(), taps.0.as_f64().unwrap_or(256.0) as usize).into())),
        "routingInfo" => function(|_| {
            let p = block(48000.0, 256);
            let list = |r: std::ops::Range<usize>| p[r].iter().map(|&v| (v as f64).into()).collect::<J>();
            Ok(obj! {
                "mode" => mode(), "matrix" => list(0..64), "gains" => list(64..72), "preampDb" => preamp_db(), "params" => list(0..128),
                "delays" => (0..8).map(|s| ((p[72 + s] + p[83 + s]) as f64).into()).collect::<J>(),
            }.into())
        }),
        "buildStage" => function(|[ctx, floats, params, large, ..]| Ok(wasm_bindgen_futures::future_to_promise(async move {
            let (mut p, floats) = ([0.0; 128], Float32Array::new(&floats.0));
            Float32Array::new(&params.0).copy_to(&mut p);
            let taps = floats.length() as usize / PATHS;
            let s = Stage::new(&ctx, &Render { floats, taps, params: p, collapsed: false }, large.truthy(), String::new()).await?;
            Ok(obj! { "input" => &s.input, "output" => &s.output, "partition" => if s.large { 512 } else { 128 } }.into())
        }).into())),
        "prepare" => function(|[floats, taps, rate, ..]| Ok(wasm_bindgen_futures::future_to_promise(async move {
            let p = prepare(&Float32Array::new(&floats.0), taps.num() as usize, rate.num(), rate.num(), String::new(), false).await?;
            Ok(p.floats.into())
        }).into())),
        "render" => function(|[floats, taps, rate, ..]| Ok(wasm_bindgen_futures::future_to_promise(async move {
            ensure_core().await?;
            let r = render(&Prepared { floats: Float32Array::new(&floats.0), taps: taps.num() as usize, rate: rate.num(), key: String::new(), room: false })?;
            Ok(obj! { "floats" => r.floats, "taps" => r.taps as u32, "params" => Float32Array::from(r.params.as_slice()), "collapsed" => r.collapsed }.into())
        }).into())),
        "applyLayoutPreset" => function(|[name, ..]| {
            Ok(apply_preset(&name.text()).into())
        }),
        "setTestHrirs" => function(|[floats, ..]| {
            TEST_PAIRS.set(floats.truthy().then(|| Float32Array::new(&floats.0)));
            PREPARED.set(None);
            DONE
        }),
        "aggregateInfo" => function(|_| Ok(match aggregate() {
            Some(a) => obj! { "available" => true, "normSq" => a.norm },
            None => obj! { "available" => false },
        }.into())),
        "stageInfo" => function(|_| Ok(match stage() {
            Some(s) => obj! { "backend" => "wasm", "variant" => if s.large { "512" } else { "128" }, "collapsed" => s.collapsed, "wired" => wired(), "taps" => s.taps as u32 },
            None => NULL,
        }.into())),
    });
}
