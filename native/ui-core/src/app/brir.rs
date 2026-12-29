//! The loaded BRIR: channel layout of WAV files, spectra and telemetry, and the
//! impulse response as the preset's IR Reverb stage prepares it.

use std::cell::{Cell, RefCell};

use js_sys::{Float32Array, Float64Array};

use super::{calc, cores, heap::Heap, persist, state::{grid, GRID_SIZE}, undo};
use crate::{args, arr, js::*, obj};

/// The IR Reverb stage's parameters, clamped as EffeTune does.
#[derive(Clone)]
pub struct IrStage {
    pub dw: f64,
    pub de: bool,
    pub dl: f64,
    pub pd: f64,
    pub cm: String,
    pub lt: J,
    pub shape: Shape,
}

/// What changes the prepared impulse response.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Shape {
    pub dc: bool,
    pub co: f64,
    pub dt: f64,
    pub tr: f64,
}

impl Default for Shape {
    fn default() -> Shape {
        Shape { dc: false, co: 0.0, dt: 100.0, tr: 100.0 }
    }
}

/// `None` when no IR Reverb stage is on.
pub fn ir_stage(preset: &J) -> Option<IrStage> {
    let stage = preset.get("pipeline").iter().find(|s| s.str("name") == "IR Reverb")?;
    if !calc::stage_enabled(&stage, preset) {
        return None;
    }
    let p = stage.get("parameters");
    let clamped = |key: &str, default: f64, lo: f64, hi: f64| p.get(key).0.as_f64().map_or(default, |v| v.clamp(lo, hi));
    Some(IrStage {
        cm: p.get("cm").0.as_string().unwrap_or("auto".into()),
        lt: p.get("lt"),
        dw: clamped("dw", -15.0, -96.0, 12.0),
        de: p.get("de").0.as_bool().unwrap_or(true),
        dl: clamped("dl", 0.0, -96.0, 12.0),
        pd: clamped("pd", 0.0, 0.0, 500.0),
        shape: Shape {
            dc: p.bool("dc"),
            co: clamped("co", 0.0, -20.0, 50.0),
            dt: clamped("dt", 100.0, 10.0, 400.0),
            tr: clamped("tr", 100.0, 1.0, 100.0),
        },
    })
}

#[derive(Clone)]
pub struct Prepared {
    pub channels: Vec<Float32Array>,
    pub leading: f64,
    pub start: f64,
    pub gains: J,
}

struct Memo {
    sources: Vec<Float32Array>,
    fs: f64,
    shape: Shape,
    result: Prepared,
}

thread_local! {
    static PENDING: Cell<bool> = const { Cell::new(false) };
    // The analyzer and the convolver prepare the same BRIR one after the other.
    static PREPARED: RefCell<Option<Memo>> = const { RefCell::new(None) };
}

// --- Results kept for the next visit ---

/// Spectra and prepared impulse response of the loaded BRIR, stored with it: else every
/// start would load ash-core for the same numbers again, which costs the tab 10 MB or
/// more, in the background for as long as it runs.
const STORED: &str = "brirReadyV1";

/// A result, the channels it was made from and all the settings that go into it.
#[derive(Clone)]
struct Held {
    raw: J,
    settings: String,
    value: J,
}

type Slot = std::thread::LocalKey<RefCell<Option<Held>>>;

thread_local! {
    static SPECTRA: RefCell<Option<Held>> = const { RefCell::new(None) };
    static IMPULSE: RefCell<Option<Held>> = const { RefCell::new(None) };
    static KEPT: RefCell<String> = const { RefCell::new(String::new()) };
    static KEEP: Cell<Option<gloo_timers::callback::Timeout>> = const { Cell::new(None) };
}

/// With the version of the assets: a new analysis makes its own results.
pub fn settings_now(rate: f64) -> String {
    let s = state();
    let shape = ir_stage(&s.get("preset")).map(|s| s.shape);
    format!("{}|{}|{rate}|{}|{}|{shape:?}", cores::version(), s.f64("sampleRate"), s.str("channelOrder"), s.str("brirTimeWindow"))
}

fn held(slot: &'static Slot, rate: f64) -> Option<J> {
    let raw = state().get("brirRawChannels");
    slot.with_borrow(|h| h.as_ref().filter(|h| js_sys::Object::is(&h.raw.0, &raw.0) && h.settings == settings_now(rate)).map(|h| h.value.clone()))
}

fn hold(slot: &'static Slot, rate: f64, value: &J) {
    slot.set(Some(Held { raw: state().get("brirRawChannels"), settings: settings_now(rate), value: value.clone() }));
    keep_soon();
}

/// The impulse response as played, at the context's rate, if it is known already.
pub fn held_impulse(rate: f64) -> Option<J> {
    held(&IMPULSE, rate)
}

pub fn hold_impulse(rate: f64, ir: &J) {
    hold(&IMPULSE, rate, ir);
}

/// Store what is held once the BRIR itself is stored.
pub fn keep_soon() {
    KEEP.set(Some(gloo_timers::callback::Timeout::new(3_000, || spawn(keep()))));
}

async fn keep() {
    let raw = state().get("brirRawChannels");
    let blob = undo::blob_id(&raw);
    if raw.truthy() && blob.is_none() {
        return; // undo's `write` calls again
    }
    let of = |slot: &'static Slot| slot.with_borrow(|h| h.clone().filter(|h| js_sys::Object::is(&h.raw.0, &raw.0)));
    let (spectra, impulse) = (of(&SPECTRA), of(&IMPULSE));
    let settings = |h: &Option<Held>| h.as_ref().map_or(String::new(), |h| h.settings.clone());
    let key = blob.as_ref().map_or(String::new(), |b| format!("{b} {} {}", settings(&spectra), settings(&impulse)));
    if KEPT.replace(key.clone()) == key {
        return;
    }
    let value = |h: &Option<Held>| h.as_ref().map_or(NULL, |h| h.value.clone());
    let record = blob.map_or(NULL, |blob| obj! {
        "blob" => blob, "spectraOf" => settings(&spectra), "spectra" => value(&spectra), "impulseOf" => settings(&impulse), "impulse" => value(&impulse),
    });
    if let Err(e) = persist::put("kv", STORED, &record).await {
        KEPT.set(String::new());
        warn("BRIR analysis not saved:", &e);
    }
}

/// The results stored for these channels; settings that differ now make them useless.
pub async fn load_kept(raw: &J, blob: &str) {
    let record = persist::get("kv", STORED).await;
    if !record.truthy() || record.str("blob") != blob {
        return;
    }
    let part = |value: &str, of: &str| record.get(value).opt().map(|value| Held { raw: raw.clone(), settings: record.str(of), value });
    let (spectra, impulse) = (part("spectra", "spectraOf"), part("impulse", "impulseOf"));
    KEPT.set(format!("{blob} {} {}", record.str("spectraOf"), record.str("impulseOf")));
    SPECTRA.set(spectra);
    IMPULSE.set(impulse);
}

fn prepare_with(core: J, channels: &[Float32Array], fs: f64, shape: Shape) -> R<Prepared> {
    let (count, len) = (channels.len(), channels.first().map_or(0, |c| c.length() as usize));
    if len == 0 {
        return Err(error("The impulse response is empty"));
    }
    let heap = Heap::new(core);
    let (input, out) = (heap.alloc(count * len * 4), heap.alloc(count * len * 4));
    let meta = heap.alloc((2 + 2 * count) * 8);
    for (c, ch) in channels.iter().enumerate() {
        heap.f32_view(input + (c * len * 4) as u32, len).set(&ch.subarray(0, len as u32), 0);
    }
    let frames = heap.run("prepare_ir", args![input, count as u32, len as u32, fs, shape.dc as u32, shape.co, shape.dt, shape.tr, out, meta])? as usize;
    if frames == 0 {
        return Err(error("IR preparation failed"));
    }
    let info = heap.read_f64(meta, 2 + 2 * count);
    let n = count as u32;
    Ok(Prepared {
        channels: (0..count).map(|c| heap.read_f32(out + (c * frames * 4) as u32, frames)).collect(),
        leading: info.get_index(0),
        start: info.get_index(1),
        gains: arr![info.slice(2, 2 + n), info.slice(2 + n, 2 + 2 * n)],
    })
}

/// EffeTune's `prepareIr`: leading silence cut, energy normalized, decay and trim
/// as the stage asks.
pub fn prepare(channels: &[Float32Array], fs: f64, shape: Shape) -> R<Prepared> {
    let hit = PREPARED.with_borrow(|m| {
        m.as_ref().filter(|m| m.fs == fs && m.shape == shape && m.sources.len() == channels.len() && m.sources.iter().zip(channels).all(|(a, b)| js_sys::Object::is(a, b))).map(|m| m.result.clone())
    });
    if let Some(hit) = hit {
        return Ok(hit);
    }
    let core = cores::ash().ok_or_else(|| error("ash-core unavailable (IR preparation)"))?;
    let result = prepare_with(core, channels, fs, shape)?;
    PREPARED.set(Some(Memo { sources: channels.to_vec(), fs, shape, result: result.clone() }));
    Ok(result)
}

/// The raw channels in the order LL, LR, RL, RR.
pub fn mapped(raw: &J, order: &str) -> Vec<Float32Array> {
    let (lr, rl) = if order == "LL_LR_RL_RR" { (1, 2) } else { (2, 1) };
    [0, lr, rl, 3].iter().filter_map(|&i| raw.idx(i).to()).collect()
}

/// `None` while ash-core is not loaded.
fn compute() -> Option<R<J>> {
    if let Some(known) = held(&SPECTRA, 0.0) {
        return Some(Ok(known));
    }
    cores::renew_ash_soon();
    let s = state();
    let core = cores::ash()?;
    Some((|| {
        let raw = s.get("brirRawChannels");
        let fs = s.f64("sampleRate");
        let raws: Vec<Float32Array> = raw.iter().filter_map(|c| c.to()).take(4).collect();
        if raws.len() < 4 {
            return Err(error("The BRIR needs four channels"));
        }
        let len = raws[0].length() as usize;
        let mapped = mapped(&raw, &s.str("channelOrder"));
        let stage = ir_stage(&s.get("preset"));
        let sources = match &stage {
            Some(stage) => prepare(&mapped, fs, stage.shape)?.channels,
            None => mapped,
        };
        let fft = (2 * len).next_power_of_two().max(65536);
        let window = match s.str("brirTimeWindow").as_str() { "full" => 0, "20ms" => 1, _ => 2 };
        const N: usize = GRID_SIZE;
        let heap = Heap::new(core);
        let src: Vec<u32> = sources.iter().map(|c| heap.put_f32(c)).collect();
        let raw: Vec<u32> = raws.iter().map(|c| heap.put_f32(c)).collect();
        let (freqs, out) = (heap.put(grid()), heap.alloc(12 * N * 4));
        let (mags, info) = (heap.alloc(4 * N * 4), heap.alloc(80));
        heap.run("analyze_spectra_windowed", args![src[0], src[1], src[2], src[3], sources[0].length(), fft as u32, fs, freqs, N as u32, window, out])?;
        let part = |i: usize| out + (i * N * 4) as u32;
        for c in 0..4 {
            heap.f32_view(mags + (c * N * 4) as u32, N).set(&heap.f32_view(part(c * 3 + 2), N), 0);
        }
        heap.run("brir_telemetry", args![raw[0], raw[1], raw[2], raw[3], len as u32, fs, 0, 3, mags, freqs, N as u32, info])?;
        let wide = |i: usize| Float64Array::new(&heap.f32_view(part(i), N));
        let path = |c: usize| obj! { "re" => wide(c * 3), "im" => wide(c * 3 + 1), "magSq" => wide(c * 3 + 2) };
        let t = heap.read_f64(info, 10).to_vec();
        Ok(obj! {
            "spectra" => obj! { "LL" => path(0), "LR" => path(1), "RL" => path(2), "RR" => path(3) },
            "telemetry" => obj! {
                "itdMs" => t[0], "ild1kDb" => t[1], "c50L" => t[2], "c50R" => t[3], "gain1kDb" => t[4],
                "binRes" => fs / fft as f64, "rt60Ms" => t[5],
            },
            "nFft" => fft as u32,
            "prepared" => stage.is_some(),
            "outerGreater" => t[6] + t[9] >= t[7] + t[8],
        })
    })())
}

fn show(data: &J, fs: f64) {
    let s = state();
    let (t, fft) = (data.get("telemetry"), data.f64("nFft"));
    s.set("brirFftSize", fft);
    s.set("brirPreparedFromPreset", data.get("prepared"));
    s.set("brirGridSpectra", data.get("spectra"));
    s.set("brirTelemetry", &t);
    text_of("brirAutoMapHint", if data.bool("outerGreater") {
        "Outer ch0/3 > Inner ch1/2 (LL,LR,RL,RR)"
    } else {
        "Inner ch1/2 > Outer ch0/3 (check LL,RL,LR,RR)"
    });
    id("brirTelemetryCard").class("hidden", false);
    let bin = format!("{} Hz", fix(fs / fft, 2));
    text_of("telItd", &format!("{} ms", signed(t.f64("itdMs"), 2)));
    text_of("telIld", &format!("{} dB", signed(t.f64("ild1kDb"), 2)));
    text_of("telC50", &format!("{} / {} dB", fix(t.f64("c50L"), 1), fix(t.f64("c50R"), 1)));
    text_of("telGain1k", &format!("{} dB", signed(t.f64("gain1kDb"), 2)));
    text_of("telBinRes", &bin);
    text_of("telRt60", &format!("{} ms", round(t.f64("rt60Ms"))));
    text_of("fftStatusBadge", &format!("FFT: {} pts ({bin}/bin)", locale(fft)));
}

/// `Number.toLocaleString()`
pub fn locale(x: f64) -> String {
    // Not through `J::call`: a plain number has no properties for `Reflect.get`.
    js_sys::Number::from(x).to_locale_string("default").into()
}

/// Spectra and telemetry of the loaded BRIR.
pub fn analyze() {
    PENDING.set(false);
    let s = state();
    if !s.bool("brirLoaded") || !s.bool("brirRawChannels") {
        s.set("brirGridSpectra", NULL);
        s.set("brirTelemetry", NULL);
        id("brirTelemetryCard").class("hidden", true);
        text_of("fftStatusBadge", "FFT: Standby");
        return;
    }
    match compute() {
        Some(Ok(data)) => {
            show(&data, s.f64("sampleRate"));
            hold(&SPECTRA, 0.0, &data);
        }
        Some(Err(e)) => warn("BRIR analysis failed:", &e),
        // The core is loaded for the first BRIR only.
        None => spawn(async {
            if cores::init_ash().await.is_some() {
                analyze();
                calc::recalculate(true);
            }
        }),
    }
}

pub fn pending() -> bool {
    PENDING.get()
}

/// A generated BRIR is delivered before its curves are computed. What reads them
/// directly calls this first.
pub fn flush() {
    if PENDING.get() {
        calc::recalculate(true);
    }
}

/// Analyze, then `after`, once the page is idle and no generation is running.
pub fn defer(done: impl FnOnce() + 'static) {
    PENDING.set(true);
    spawn(async move {
        sleep(30).await;
        while super::ash_synth::busy() {
            sleep(50).await;
        }
        flush();
        done();
    });
}

/// Decode a WAV file as four channels.
pub async fn parse_wav(bytes: J) -> R {
    let wav = cores::decode_wav(bytes).await?;
    let ch = wav.get("channels");
    let silence = || Float32Array::new_with_length(wav.f64("numFrames") as u32);
    let four = match wav.f64("numChannels") as u32 {
        4.. => arr![ch.idx(0), ch.idx(1), ch.idx(2), ch.idx(3)],
        2 => {
            toast("2ch stereo WAV detected; mapped to ipsilateral LL/RR with zero cross-terms.", "warn");
            arr![ch.idx(0), silence(), silence(), ch.idx(1)]
        }
        _ => {
            toast("1ch mono WAV detected; duplicated to LL/RR.", "warn");
            arr![ch.idx(0), silence(), silence(), Float32Array::new(&ch.idx(0).0)]
        }
    };
    wav.set("fourCh", four);
    Ok(wav)
}

/// Put a BRIR into the state (LL, LR, RL, RR as in the file).
pub fn load(four: &J, fs: f64, channels: f64, frames: f64, name: &str) {
    let s = state();
    s.set("sampleRate", fs);
    s.set("brirNumChannels", channels);
    s.set("brirLengthSamples", frames);
    s.set("brirRawChannels", four);
    s.set("brirLoaded", true);
    s.set("brirFileName", name);
    engine().set("brirBufferCacheKey", "");
}

/// The prepared copy goes once both the analyzer and the convolver had it.
pub fn forget_prepared() {
    PREPARED.set(None);
}

pub fn unload() {
    let s = state();
    s.set("brirLoaded", false);
    s.set("brirFileName", "");
    for key in ["brirRawChannels", "brirGridSpectra", "brirTelemetry"] {
        s.set(key, NULL);
    }
    engine().set("brirBufferCacheKey", "");
    engine().set("brirBufferCache", NULL);
    PREPARED.set(None);
    SPECTRA.set(None);
    IMPULSE.set(None);
    keep_soon();
}

pub fn init() {
    expose("analyzeBrirSpectraAndTelemetry", |_| {
        analyze();
        DONE
    });
    expose("flushBrirAnalysis", |_| {
        flush();
        DONE
    });
    expose("deferBrirAnalysis", |[after, ..]| {
        defer(move || {
            after.invoke(&[]);
        });
        DONE
    });
    expose_async("parseWavBuffer", |[bytes, ..]| async { parse_wav(bytes).await.map(Into::into) });
    expose("getEffeTuneIrStageParams", |[preset, ..]| {
        Ok(match ir_stage(&preset.or(state().get("preset"))) {
            None => NULL,
            Some(s) => obj! {
                "cm" => s.cm, "lt" => s.lt, "dw" => s.dw, "de" => s.de, "dl" => s.dl, "pd" => s.pd,
                "dc" => s.shape.dc, "co" => s.shape.co, "dt" => s.shape.dt, "tr" => s.shape.tr,
            },
        }.into())
    });
    expose("prepareBrirEffeTune", |[channels, fs, p, ..]| {
        let d = Shape::default();
        let shape = Shape { dc: p.bool("dc"), co: p.f64_or("co", d.co), dt: p.f64_or("dt", d.dt), tr: p.f64_or("tr", d.tr) };
        let list: Vec<Float32Array> = channels.iter().filter_map(|c| c.to()).collect();
        let r = prepare(&list, fs.num(), shape)?;
        Ok(obj! {
            "channels" => r.channels.into_iter().map(J::from).collect::<J>(),
            "leadingSilenceFrames" => r.leading, "startFrame" => r.start,
            "initialGains" => r.gains.idx(0), "finalGains" => r.gains.idx(1),
        }.into())
    });
}
