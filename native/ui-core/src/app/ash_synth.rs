//! BRIR generation (ASH-Toolset `generate_integrated_brir`): the settings of the Room
//! panel as a job for `ash-host`, and publishing its result.
//!
//! Synthesis runs at 44.1 kHz like upstream; the sample rate chosen is the export's.
//! Deviations: custom room files, the two room targets that are biquads, and the LF
//! suppression that precompiled listeners already have.

use std::{cell::{Cell, RefCell}, rc::Rc};

use gloo_timers::callback::Timeout;
use js_sys::Float64Array;

use super::{ash_data::{self as data, ash}, brir, cores, engine, export, files, persist, state::sample_rate, surround, toast, undo};
use crate::{args, js::*, obj};

const FS: f64 = 44100.0;

type Progress = Rc<dyn Fn(f64, &str)>;

#[derive(Clone, Default)]
pub struct Request {
    /// Made for this revision of the settings; not published if they changed since.
    pub auto: Option<u32>,
    /// The caller puts the loaded BRIR back.
    pub background: bool,
    /// Directions `{azimDeg, elevDeg}` to return as ear pairs too, with gains in dB.
    pub capture: Option<(J, J)>,
    pub progress: Option<Progress>,
}

impl Request {
    fn outdated(&self) -> bool {
        self.auto.is_some_and(|revision| revision != REVISION.get())
    }
}

thread_local! {
    static RUNNING: Cell<u32> = const { Cell::new(0) };
    static REVISION: Cell<u32> = const { Cell::new(0) };
    static DUE: Cell<bool> = const { Cell::new(false) };
    static AUTO: Cell<bool> = const { Cell::new(false) };
    static AUTO_TIMER: Cell<Option<Timeout>> = const { Cell::new(None) };
    static REUSE_TIMER: Cell<Option<Timeout>> = const { Cell::new(None) };
    static GRID_TIMER: Cell<Option<Timeout>> = const { Cell::new(None) };
    static RESPONSES_DUE: Cell<bool> = const { Cell::new(false) };
    static HOLDS: Cell<bool> = const { Cell::new(false) };
    static WANTED: RefCell<Option<J>> = const { RefCell::new(None) };
    static BAR_TIMER: Cell<Option<Timeout>> = const { Cell::new(None) };
    // `loaded_ms` at the last BRIR.
    static FETCHED: Cell<f64> = const { Cell::new(0.0) };
    /// The bar shows a download that the next BRIR waited for.
    static DOWNLOADED: Cell<bool> = const { Cell::new(false) };
    static EXPORTING: Cell<bool> = const { Cell::new(false) };
}

pub fn busy() -> bool {
    RUNNING.get() > 0
}

/// Whether the engine holds what the next edit reuses.
pub fn holds_edits() -> bool {
    HOLDS.get()
}

/// Whether anything has asked for the datasets.
pub fn wanted() -> bool {
    WANTED.with_borrow(Option::is_some)
}

// --- Idle memory ---

/// How long after a generation or a loaded dataset what edits reuse stays, up to
/// 200 MB: the engine, the workers, WebGPU and the datasets. An edit after that takes
/// about 0.2 s longer.
pub const KEEP_MS: u32 = 5_000;
/// Raw SOFA impulse responses (up to 40 MB) are only needed to build the grid.
const RESPONSES_MS: u32 = 3_000;
/// The listener's finished grid (4 MB) stays longer: with it no listener is read again.
const KEEP_GRID_MS: u32 = 120_000;

fn release_now() {
    if busy() {
        return;
    }
    REUSE_TIMER.set(None);
    HOLDS.set(false);
    ash_host::release_caches();
    GRID_TIMER.set(Some(Timeout::new(KEEP_GRID_MS, ash_host::release_grid)));
    data::release_caches();
    data::release_sectors(&ash().get("loadedRoomIr"));
    release_responses();
    cores::settle_ash();
    cores::collect_soon();
}

/// Immediately release idle workers and transient synthesis caches when the tab is hidden.
pub fn on_hidden() {
    ash_host::release_helpers();
    if !busy() && (HOLDS.get() || cores::ash().is_some()) {
        release_now();
    }
}

/// What edits reuse goes `delay` ms after the last generation: `KEEP_MS`, or sooner
/// after a speaker set, which is not edited afterwards.
pub fn schedule_release(delay: u32) {
    HOLDS.set(true);
    GRID_TIMER.set(None);
    REUSE_TIMER.set(Some(Timeout::new(delay, move || {
        if busy() {
            return schedule_release(delay);
        }
        release_now();
    })));
    if !RESPONSES_DUE.replace(true) {
        after(RESPONSES_MS, release_responses_later);
    }
}

fn release_responses() {
    data::release_ir(&ash().get("loadedListenerSofa"));
    data::release_ir(&ash().at("loadedRoomIr.sofa"));
}

/// The impulse responses of a listener (40 MB for a dense one) are only read to build
/// its grid: they go ten seconds after they came, however many edits follow.
fn release_responses_later() {
    if busy() || surround::building() {
        return after(1000, release_responses_later);
    }
    RESPONSES_DUE.set(false);
    if ash().at("loadedListenerSofa").bool("irFlat") || ash().at("loadedRoomIr.sofa").bool("irFlat") {
        release_responses();
        cores::collect_soon();
    }
}

// --- Settings ---

fn number(name: &str, lo: f64, hi: f64, default: f64) -> f64 {
    let v = parse_float(&value_of(name));
    if v.is_finite() { v.clamp(lo, hi) } else { default }
}

struct Speaker {
    az: f64,
    elev: f64,
    gain: f64,
}

impl Speaker {
    fn read(side: &str, az: f64) -> Speaker {
        let name = |what: &str| format!("ash{side}{what}");
        Speaker {
            az: number(&name("AzimSelect"), 0.0, 355.0, az).trunc(),
            elev: number(&name("ElevSelect"), -60.0, 60.0, 0.0).trunc(),
            gain: number(&name("GainInput"), -100.0, 20.0, 0.0),
        }
    }
    fn js(&self) -> J {
        obj! { "azDeg" => self.az, "elevDeg" => self.elev, "gainDb" => self.gain }
    }
    fn text(&self, name: &str) -> String {
        format!("{name}({}°/{}°/{}dB)", self.az, self.elev, self.gain)
    }
}

/// The room targets that are not upstream's.
fn target_biquads(target: &str) -> Vec<f64> {
    let shelves: [(i32, f64, f64, f64); 2] = match target {
        "bk1974" => [(1, 120.0, 2.5, 0.707), (2, 4000.0, -2.0, 0.45)],
        "tilt1db" => [(1, 250.0, 3.0, 0.45), (2, 4000.0, -3.0, 0.45)],
        _ => return vec![],
    };
    shelves.iter().flat_map(|&(kind, f, gain, q)| ash_core::analyzer::design_biquad_rbj(kind, f, gain, q, FS)).collect()
}

/// Load the EQ and sub filters of the current settings while others are still being
/// chosen, so that a generation is all computing.
fn prefetch() {
    spawn(async {
        let _ = data::eq_filter("room", &value_of("ashRoomTargetSelect")).await;
        let _ = data::eq_filter("pinna", &value_of("ashDriverEarSelect")).await;
        let _ = data::eq_filter("elf", &value_of("ashLoudnessSelect")).await;
        let _ = data::rolloff_filter(checked("ashHpRolloffCheck")).await;
        let sub = value_of("ashLfExtSelect");
        if sub != "none" && number("ashLfXoverSlider", 0.0, 1e4, 0.0) >= 8.0 {
            let _ = data::sub_response(&sub).await;
        }
    });
}

/// Get everything ready for a generation.
pub fn prewarm() {
    prefetch();
    spawn(async {
        if cores::init_ash().await.is_some() {
            let _ = ash_host::prewarm();
            schedule_release(3_000); // there may be no generation
        }
    });
}

// --- Progress ---

struct Bar {
    started: f64,
    shown: Cell<f64>,
    yielded: Cell<f64>,
    /// Some progress was shown.
    drawn: Cell<bool>,
    also: Option<Progress>,
    /// Whoever asked shows the progress in a bar of its own.
    elsewhere: bool,
}

/// How long a finished bar stays, with the times.
pub const RESULT_MS: u32 = 6000;

fn hide_progress() {
    BAR_TIMER.set(None);
    id("ashSynthProgressWrap").class("hidden", true);
}

/// Later, unless something is shown before that.
fn hide_after(ms: u32) {
    BAR_TIMER.set(Some(Timeout::new(ms, || {
        if data::loading() || busy() || DUE.get() || AUTO.get() {
            hide_after(500);
        } else {
            hide_progress();
        }
    })));
}

/// Let a bar that is full fill up from nothing, by CSS alone; `false`: end that.
pub fn fill_up(bar: &str, on: bool) {
    thread_local!(static TURN: Cell<bool> = const { Cell::new(false) });
    let turn = if on { !TURN.replace(!TURN.get()) } else { false };
    id(bar).class("bar-fill-a", on && turn);
    id(bar).class("bar-fill-b", on && !turn);
}

fn draw_bar(percent: f64, label: &str, right: &str, dim: bool) {
    BAR_TIMER.set(None);
    let wrap = id("ashSynthProgressWrap");
    wrap.class("hidden", false);
    wrap.set("title", "");
    fill_up("ashSynthProgressBar", false);
    let style = id("ashSynthProgressBar").get("style");
    style.set("width", format!("{}%", percent.clamp(0.0, 100.0)));
    style.set("opacity", if dim { "0.4" } else { "" });
    text_of("ashSynthStageText", label);
    text_of("ashSynthTimerText", right);
}

/// Whether a bar's panel is open; read from attributes, which needs no layout.
fn in_sight(bar: &str) -> bool {
    !id(bar).call("closest", args!["[hidden], details:not([open])"]).some()
}

/// The finished BRIR, in the bar for a while; without one in sight, in a toast.
fn show_result(room: &str, frames: f64, rate: f64, times: &str, at_once: bool) {
    let samples = brir::locale(frames);
    draw_bar(100.0, &format!("BRIR ready · {samples} samples"), times, false);
    // After a download the bar goes on from there.
    if at_once && !DOWNLOADED.replace(false) {
        fill_up("ashSynthProgressBar", true);
    }
    let wrap = id("ashSynthProgressWrap");
    wrap.set("title", format!("{room}: {samples} samples @ {rate} Hz"));
    hide_after(RESULT_MS);
    if !in_sight("ashSynthProgressWrap") && !in_sight("spatialGenProgressWrap") {
        toast::show(&format!("BRIR ready · {samples} samples · {times}"), "success", Some("ashReadyToast"));
    }
}

/// A room or listener being downloaded, in the bar of the generation that waits for it
/// or follows; `None`: finished.
pub fn show_download(progress: Option<&data::Progress>) {
    let Some(p) = progress else {
        // The generation follows in the same bar.
        draw_bar(100.0, "Downloaded", &id("ashSynthTimerText").str("textContent"), false);
        return hide_after(1500);
    };
    DOWNLOADED.set(true);
    // Without a size the bar stays full and dim.
    draw_bar(100.0 * p.share.unwrap_or(1.0), &p.what, &p.size, p.share.is_none());
}

impl Bar {
    fn show(&self, percent: f64, label: &str) {
        self.shown.set(now());
        if !self.elsewhere {
            self.drawn.set(true);
            let ms = round(now() - self.started);
            if DOWNLOADED.get() {
                draw_bar(100.0, label, &format!("{ms} ms"), false); // it never goes back
            } else {
                draw_bar(percent, label, &format!("{ms} ms ({}%)", round(percent)), false);
            }
        }
    }

    /// At most ten page changes a second, and none in the first 100 ms: a change
    /// queues a frame, which would run before the workers' replies.
    async fn step(self: Rc<Self>, percent: f64, label: String) {
        if percent >= 100.0 || now() - self.shown.get() >= 100.0 {
            self.show(percent, &label);
        }
        if let Some(also) = &self.also {
            also(percent.clamp(0.0, 100.0) / 100.0, &label);
        }
        if now() - self.yielded.get() >= 50.0 {
            self.yielded.set(now());
            next_task().await;
        }
    }
}

/// Let the page handle its events. Not a timer: nested ones are clamped to 4 ms.
async fn next_task() {
    let (tx, rx) = futures_channel::oneshot::channel::<()>();
    let Ok(channel) = web_sys::MessageChannel::new() else { return };
    let (port1, tx) = (J(channel.port1().into()), Cell::new(Some(tx)));
    port1.set("onmessage", function(move |_| {
        if let Some(tx) = tx.take() {
            let _ = tx.send(());
        }
        DONE
    }));
    J(channel.port2().into()).call("postMessage", args![0]);
    let _ = rx.await;
    port1.call("close", &[]);
}

// --- Generation ---

fn word(s: &str) -> String {
    let mut out = String::new();
    for c in s.chars() {
        if c.is_ascii_alphanumeric() { out.push(c) } else if !out.ends_with('_') { out.push('_') }
    }
    out
}

async fn run(request: &Request) -> R {
    let bar = Rc::new(Bar { started: now(), shown: Cell::new(now()), yielded: Cell::new(now()), drawn: Cell::new(false), also: request.progress.clone(), elsewhere: request.background });
    let loaded_before = data::loaded_ms();
    let export_fs = number("ashSampleRateSelect", 8000.0, 384_000.0, FS);
    let spatial = number("advSpatialRes", 0.0, 2.0, 0.0).trunc();
    let (left, right) = (Speaker::read("Fl", 30.0), Speaker::read("Fr", 330.0));
    let (target, sub, correction) = (value_of("ashRoomTargetSelect"), value_of("ashLfExtSelect"), value_of("ashDirCorrectionSelect"));
    let crossover = number("ashLfXoverSlider", 0.0, 1e4, 0.0);
    let use_sub = crossover >= 8.0 && sub != "none";

    // Alongside the datasets; a failure is reported where the filters are needed.
    let filters = {
        let (target, ear, loudness, rolloff) = (target.clone(), value_of("ashDriverEarSelect"), value_of("ashLoudnessSelect"), checked("ashHpRolloffCheck"));
        J::from(wasm_bindgen_futures::future_to_promise(async move {
            let (room, pinna, bass, loud) = futures_util::try_join!(
                data::eq_filter("room", &target), data::eq_filter("pinna", &ear), data::rolloff_filter(rolloff), data::eq_filter("elf", &loudness),
            )?;
            Ok(crate::arr![room, pinna, bass, loud].into())
        }))
    };
    filters.call("catch", args![function(|_| DONE)]);

    bar.clone().step(3.0, "Loading listener HRTF dataset...".into()).await;
    let loaded = ash().at("loadedListenerSofa.loadedListenerKey").text();
    if value_of("ashListenerTypeSelect") == "user_sofa" {
        data::load_own_listener().await;
    } else if data::chosen_listener().is_some_and(|l| !loaded.starts_with(&format!("{}|", l.str("id")))) {
        data::load_listener().await;
    }
    let sofa = ash().get("loadedListenerSofa");
    if !sofa.truthy() {
        return Err(error("No listener HRTF loaded — select a listener (or upload a .sofa)."));
    }
    let code = value_of("ashSpaceSelect");
    let own = data::own_room();
    if own.is_none() && ash().at("loadedRoomIr.id").text() != code {
        data::load_room().await;
    }
    let room = ash().get("loadedRoomIr").or(obj! { "id" => "AS-148", "name" => "Anechoic Chamber - AS-148", "rt60" => 0, "channels" => NULL });
    // The catalog's crossover order, fade and FFT size belong to its own rooms.
    let record = if own.is_some() { UNDEF } else { data::space(&code).unwrap_or(UNDEF) };
    let (room_name, rt60_ms) = (room.str("name"), round(room.f64_or("rt60", 0.0) * 1000.0));
    if rt60_ms > 0.0 && !["channels", "sectors", "sofa"].iter().any(|k| room.bool(k)) && !room.bool("ashParsedKey") {
        return Err(error(&format!("Room data for {room_name} is unavailable (fetch failed?) — generation aborted.")));
    }
    cores::init_ash().await.ok_or_else(|| error("ASH WASM core unavailable (ash-core required)"))?;

    let or = |key: &str, default: f64| Some(record.f64_or(key, 0.0)).filter(|v| *v != 0.0).unwrap_or(default);
    let anechoic = record.get("name").or(room_name.as_str().into()).text().to_lowercase().contains("anechoic");
    let ready = sofa.bool("ashPreprocessed");
    // As the upstream widget and then the generation round it.
    let gain = (round(round(number("ashDirectGainSlider", -1e3, 1e3, 0.0) * 10.0) / 10.0 * 100.0) / 100.0).clamp(-10.0, 10.0);
    // The catalog's own flip is already in the responses.
    let flipped = sofa.bool("catalogFlipApplied");
    let flip = match value_of("advDirectPolarity").as_str() { "Reversed" | "Invert" => !flipped, "Original" => flipped, _ => false };
    let delay_ms = round(number("advEarlyReflDelay", 0.0, 10.0, 0.5) * 10.0) / 10.0;
    let sub_rows = if use_sub { data::sub_response(&sub).await? } else { NULL };
    let method = value_of("advCalibMethod");
    let method = if method.is_empty() { "Min. Phase FIR - Enhanced".to_string() } else { method };
    let steps = bar.clone();
    let progress = function(move |[percent, label, ..]| {
        let step = steps.clone().step(percent.num(), label.text());
        Ok(wasm_bindgen_futures::future_to_promise(async move {
            step.await;
            DONE
        }).into())
    });
    let (dirs, gains) = request.capture.clone().unwrap_or((NULL, NULL));

    let result = J(ash_host::synthesize(obj! {
        "sofa" => &sofa, "room" => &room, "subRows" => sub_rows, "eqFirs" => filters, "progress" => progress,
        "nFft" => if record.get("lowRt60").0 == false { 131072 } else { 65536 },
        "orderCrossover" => or("orderCrossover", 9.0), "fadeStartMs" => or("fadeStart", 0.0),
        "measRt60Ms" => rt60_ms, "erDelaySmp" => (delay_ms / 1000.0 * FS).trunc(),
        "spkFl" => left.js(), "spkFr" => right.js(), "spatialRes" => spatial, "forceSym" => value_of("advForceSymmetry"),
        "directGainDb" => gain, "gridScale" => engine::db_gain(gain) * if flip { -1.0 } else { 1.0 },
        "fbFiltering" => checked("advZeroPhaseLfExt") || crossover < 45.0, "useSub" => use_sub, "lfXover" => crossover,
        "tailCropDb" => round(number("advTailCropDb", -120.0, -60.0, -90.0) * 10.0) / 10.0,
        "maxOutLen" => number("advMaxOutLen", 128.0, 131_072.0, 131_072.0).trunc(),
        "grid" => obj! {
            "dirFixUi" => correction.as_str(), "dirFix" => data::direction_fix(&correction), "preprocessed" => ready,
            "lfSuppression" => checked("advLfNoiseSupp") && !anechoic && !ready,
            "suppCutoffHz" => number("advSuppCutoff", 20.0, 200.0, 120.0), "suppZeroPhase" => checked("advZeroPhaseSupp"),
        },
        "dfMode" => value_of("advDfCalib"), "calibMethod" => method.as_str(),
        "calibLowHz" => number("advCalibLowHz", 1.0, 500.0, 10.0), "calibHighHz" => number("advCalibHighHz", 5000.0, 22050.0, 19500.0),
        "calibSmoothN" => number("advCalibSmoothN", 1.0, 48.0, 6.0).trunc(), "calibFactor" => number("advCalibFactor", 0.0, 1.0, 1.0),
        "firLen" => number("advGeneralFirLen", 256.0, 8192.0, 4096.0).trunc(),
        "legacy" => Float64Array::from(target_biquads(&target).as_slice()),
        "exportFs" => export_fs, "captureDirs" => dirs, "capturePairGainsDb" => gains,
    }.0).await?);
    if request.outdated() {
        hide_progress();
        return Ok(UNDEF);
    }

    let s = state();
    let channels = result.get("channels");
    let frames = channels.idx(0).len() as f64;
    let listener = match value_of("ashListenerTypeSelect").as_str() {
        "user_sofa" => sofa.str("name"),
        _ => data::chosen_listener().map_or("HATS".into(), |l| l.str("name")),
    };
    brir::load(&channels, export_fs, 4.0, frames, &format!("ASH_{}_{}.wav", word(&room_name), word(&listener)));
    for (key, from) in [("brirExportScale", "exportScale"), ("brirMaxAmpEst", "peakGlobal"), ("brirCropSamples", "cropSamples")] {
        s.set(key, result.get(from));
    }
    let relayed = sofa.bool("loadedViaProxy");
    let kind = sofa.get("loadedKind").or(if ready { "npy" } else { "sofa" }.into()).text();
    let known = sofa.str("loadedListenerKey");
    s.set("brirProvenance", obj! {
        "upstreamCommit" => data::COMMIT, "spatialRes" => spatial, "spaceId" => data::room_label(), "listenerKind" => kind.as_str(), "listenerViaProxy" => relayed,
        "gdriveHigh" => data::precompiled(known.split('|').next().unwrap_or("")),
        "fl" => left.js(), "fr" => right.js(), "calibMethod" => method, "directGainDb" => gain, "exportFs" => export_fs,
    });
    let info = id("ashSofaMetaBox");
    let text = info.str("textContent");
    info.set("textContent", format!("{} | Synth: upstream@{} res{spatial} {kind}{} {} {}", text.split(" | Synth:").next().unwrap_or(""),
        &data::COMMIT[..7], if relayed { " via proxy" } else { "" }, left.text("FL"), right.text("FR")));

    files::sync_slots();
    engine::schedule();
    if !request.background {
        // Curves, telemetry and the copy for the next visit follow later.
        let made = channels.clone();
        brir::defer(move || if state().get("brirRawChannels") == made { persist::keep_generated() });
    }
    let loaded_now = data::loaded_ms();
    let render = now() - bar.started - (loaded_now - loaded_before);
    if request.background {
        FETCHED.set(FETCHED.get() + loaded_now - loaded_before); // not of the next BRIR
    } else {
        show_result(&room_name, frames, export_fs, &data::times(loaded_now - FETCHED.replace(loaded_now), render), !bar.drawn.get());
        DOWNLOADED.set(false);
    }
    let capture = result.get("capture");
    if capture.truthy() {
        capture.set("renderMs", render);
    }
    Ok(capture)
}

/// Generate with the current settings; returns the captured pairs, if asked for.
pub async fn generate(request: Request) -> R {
    if request.auto.is_none() && !request.background {
        cancel_auto(); // this one has the current settings
    }
    while busy() {
        sleep(20).await;
    }
    RUNNING.set(RUNNING.get() + 1);
    let result = run(&request).await;
    RUNNING.set(RUNNING.get() - 1);
    schedule_release(if request.capture.is_some() { 2_500 } else { KEEP_MS });
    result
}

/// `generate` with failures shown.
async fn generate_shown(request: Request) -> J {
    let attempt = request.clone();
    generate(request).await.unwrap_or_else(|e| {
        warn("ASH synthesis failed:", &e);
        hide_progress();
        if !attempt.outdated() {
            toast(&format!("ASH synthesis failed: {}", message(&e)), "error");
        }
        UNDEF
    })
}

// --- Generation by itself ---

/// Settings of the panel that do not change the BRIR. The collection only filters the
/// room list; its handler announces the room if that changed.
const NOT_IN_BRIR: [&str; 3] = ["advCorsProxy", "ashSpaceCategorySelect", "ashExportBitDepthSelect"];

/// A setting of the BRIR changed: generate it, after `delay` ms without another change.
fn changed(delay: u32) {
    REVISION.set(REVISION.get() + 1);
    DUE.set(true);
    schedule_auto(delay);
    crate::spatial::room_changed(false);
}

/// Other data under a name that may be the same.
fn uploaded() {
    crate::spatial::room_changed(true);
    changed(0);
}

/// Everything in the Room panel that shapes the impulse response of a speaker in a given
/// direction: the same text, the same sound.
pub async fn room_key() -> String {
    const VALUES: [&str; 19] = ["ashDirCorrectionSelect", "ashDirectGainSlider", "ashDriverEarSelect", "ashLoudnessSelect", "ashLfXoverSlider",
        "advDirectPolarity", "advEarlyReflDelay", "advForceSymmetry", "advTailCropDb", "advMaxOutLen", "advSuppCutoff", "advDfCalib", "advCalibMethod",
        "advCalibLowHz", "advCalibHighHz", "advCalibSmoothN", "advCalibFactor", "advGeneralFirLen", "ashListenerTypeSelect"];
    const CHECKS: [&str; 4] = ["ashHpRolloffCheck", "advZeroPhaseLfExt", "advLfNoiseSupp", "advZeroPhaseSupp"];
    let listener = if value_of("ashListenerTypeSelect") == "user_sofa" {
        let loaded = ash().at("loadedListenerSofa.loadedListenerKey").text();
        match loaded.strip_prefix("user|") {
            Some(name) => name.to_string(),
            None => persist::get("files", "userSofa").await.get("files").idx(0).str("name"),
        }
    } else {
        data::chosen_listener().map_or(String::new(), |l| l.str("id"))
    };
    // An uploaded filter has its file's name in the list.
    let shown = |name: &str| id(name).get("selectedOptions").idx(0).str("textContent");
    let mut parts = vec![data::room_label(), listener, shown("ashRoomTargetSelect"), shown("ashLfExtSelect")];
    parts.extend(VALUES.map(value_of));
    parts.extend(CHECKS.map(|name| (checked(name) as u8).to_string()));
    parts.join("|")
}

fn schedule_auto(delay: u32) {
    AUTO_TIMER.set(Some(Timeout::new(delay, || {
        // A speaker set or a blind test has the settings and the engine.
        if busy() || AUTO.get() || undo::paused() {
            return schedule_auto(10);
        }
        DUE.set(false);
        AUTO.set(true);
        spawn(async {
            generate_changed(REVISION.get()).await;
            AUTO.set(false);
        });
    })));
}

async fn generate_changed(revision: u32) {
    let _ = want().wait().await;
    if value_of("ashListenerTypeSelect") == "user_sofa" {
        data::load_own_listener().await;
        if !ash().at("loadedListenerSofa.loadedListenerKey").text().starts_with("user|") {
            return; // no file chosen yet; its upload generates
        }
    }
    surround::grid_built().await; // it uses the same workers
    if revision == REVISION.get() {
        generate_shown(Request { auto: Some(revision), ..Default::default() }).await;
    }
}

/// Another BRIR takes the place of the one being generated for a change.
pub fn cancel_auto() {
    REVISION.set(REVISION.get() + 1);
    DUE.set(false);
    AUTO_TIMER.set(None);
}

/// Wait until the BRIR belongs to the settings shown.
pub async fn settled() {
    while DUE.get() || AUTO.get() || busy() {
        sleep(20).await;
    }
}

/// The room and the listener load with the first setting changed in the Room panel, a
/// generation or surround, not at boot nor when the panels are looked at: a session
/// with a finished BRIR never needs them, and a personal HRTF takes over 100 MB while
/// it is read.
pub fn want() -> J {
    WANTED.with_borrow_mut(|w| w.get_or_insert_with(|| {
        let _ = ash_host::start_gpu_when_idle();
        let load: J = wasm_bindgen_futures::future_to_promise(async {
            let room = async {
                if !ash().bool("loadedRoomIr") {
                    data::load_room().await;
                }
            };
            futures_util::join!(room, data::load_listener());
            schedule_release(KEEP_MS);
            DONE
        }).into();
        win().set("ashDatasetsWanted", &load);
        load
    }).clone())
}

pub async fn want_loaded() {
    if !ash().bool("loadedListenerSofa") {
        let _ = want().wait().await;
    }
}

/// What a generation changes, put back when this is dropped: the BRIR, the datasets,
/// the texts. Toasts are off meanwhile.
pub struct Aside {
    state: Vec<(&'static str, J)>,
    room: J,
    listener: J,
    texts: Vec<(J, String)>,
    values: Vec<(&'static str, String)>,
    auto: Option<bool>,
    _paused: undo::Paused,
}

const CHOICES: [&str; 7] = ["ashSpaceCategorySelect", "ashSpaceSelect", "ashListenerTypeSelect", "ashDatasetSelect", "ashListenerSelect", "ashSampleRateSelect", "ashLfXoverSlider"];

impl Aside {
    /// Whoever tries out other rooms and listeners has the whole panel put back.
    pub fn new() -> Aside {
        let mut aside = Aside::keeping(&CHOICES);
        aside.auto = Some(checked("ashLfAutoCheck"));
        aside
    }

    /// Of the panel only these are put back: the rest may be changed by the user meanwhile.
    fn keeping(choices: &[&'static str]) -> Aside {
        toast::quiet(true);
        let s = state();
        Aside {
            state: ["sampleRate", "brirNumChannels", "brirLengthSamples", "brirRawChannels", "brirLoaded", "brirFileName", "brirExportScale",
                "brirMaxAmpEst", "brirCropSamples", "brirProvenance", "brirGridSpectra", "brirTelemetry", "brirNormLinear", "brirFftSize",
                "brirPreparedFromPreset", "brirTimeWindow"].into_iter().map(|k| (k, s.get(k))).collect(),
            room: ash().get("loadedRoomIr"),
            listener: ash().get("loadedListenerSofa"),
            texts: ["ashRoomStatusPill", "ashListenerStatusPill", "ashSofaMetaBox", "ashLfXoverVal"].into_iter()
                .map(|n| (id(n), id(n).str("textContent"))).collect(),
            values: choices.iter().map(|&n| (n, value_of(n))).collect(),
            auto: None,
            _paused: undo::Paused::new(),
        }
    }
}

impl Drop for Aside {
    fn drop(&mut self) {
        let s = state();
        for (key, value) in &self.state {
            s.set(key, value);
        }
        ash().set("loadedRoomIr", &self.room);
        ash().set("loadedListenerSofa", &self.listener);
        engine().set("brirBufferCacheKey", "");
        for (name, value) in &self.values {
            id(name).set("value", value.as_str());
            match *name {
                "ashSpaceCategorySelect" => data::fill_spaces(),
                "ashListenerTypeSelect" => data::fill_datasets(),
                "ashDatasetSelect" => data::fill_listeners(),
                _ => {}
            }
        }
        if let Some(auto) = self.auto {
            id("ashLfAutoCheck").set("checked", auto);
        }
        for (el, text) in &self.texts {
            el.set("textContent", text.as_str());
        }
        files::sync_slots();
        engine::schedule();
        toast::quiet(false);
    }
}

/// Ear pairs of speakers in several directions, from one run in the background.
/// `everywhere`: at the highest spatial resolution, whatever the panel says. The lower
/// ones have no sound for directions between their steps, such as heights of 45 degrees.
pub async fn capture_pairs(dirs: J, gains: J, rate: f64, everywhere: bool, progress: Option<Progress>) -> R {
    want_loaded().await;
    settled().await;
    let _aside = Aside::keeping(&["ashSampleRateSelect", "advSpatialRes"]);
    if everywhere {
        id("advSpatialRes").set("value", "2");
    }
    let rates = id("ashSampleRateSelect");
    if rates.get("options").iter().any(|o| o.str("value").parse() == Ok(rate)) {
        rates.set("value", num_text(rate));
    }
    // Both use the worker pool.
    surround::grid_built().await;
    let n = dirs.len();
    let capture = generate(Request { background: true, capture: Some((dirs, gains)), progress, ..Default::default() }).await?;
    if capture.get("pairs").len() < n {
        return Err(error("ASH synthesis produced no speaker capture (check the listener and room)."));
    }
    Ok(capture)
}

// --- Panel ---

const ELEVATIONS: [&[i32]; 3] = [
    &[-30, -15, 0, 15, 30],
    &[-45, -30, -15, -10, -5, 0, 5, 10, 15, 30, 45],
    &[-50, -45, -40, -35, -30, -25, -20, -15, -10, -5, 0, 5, 10, 15, 20, 25, 30, 35, 40, 45, 50],
];

fn fill_elevations() {
    let list = ELEVATIONS[number("advSpatialRes", 0.0, 2.0, 0.0) as usize];
    for name in ["ashFlElevSelect", "ashFrElevSelect"] {
        let select = id(name);
        let before = select.str("value");
        select.set("innerHTML", list.iter().map(|v| format!(r#"<option value="{v}">{}{v}°</option>"#, if *v > 0 { "+" } else { "" })).collect::<String>());
        select.set("value", if before.parse().is_ok_and(|v| list.contains(&v)) { before } else { "0".into() });
    }
}

fn sync_angle_preset() {
    let (left, right) = (number("ashFlAzimSelect", 0.0, 355.0, 30.0) as i32, number("ashFrAzimSelect", 0.0, 355.0, 330.0) as i32);
    let preset = id("ashSpeakerAngleSelect");
    let wanted = if (360 - left) % 360 == right { left.to_string() } else { "custom".into() };
    let known = preset.get("options").iter().any(|o| o.str("value") == wanted);
    preset.set("value", if known { wanted } else { "custom".into() });
}

/// A file input of the panel; failures are shown as `what`.
fn upload<F: std::future::Future<Output = R<String>> + 'static>(input: &str, what: &'static str, use_file: fn(J) -> F) {
    files::file_input(input, move |files| spawn(async move {
        match use_file(files.idx(0)).await {
            Ok(done) => toast(&done, "success"),
            Err(e) => toast(&format!("{what} error: {}", message(&e)), "error"),
        }
    }));
}

async fn own_listener(file: J) -> R<String> {
    let name = file.str("name");
    let sofa = data::parse_sofa(&file, &name).await?;
    data::use_own_listener(&sofa, &name);
    persist::keep_upload("userSofa", &file);
    surround::listener_changed();
    uploaded();
    Ok(format!("Loaded local listener SOFA: {name}"))
}

async fn own_room(file: J) -> R<String> {
    let name = file.str("name");
    data::use_own_room(&file, &name).await?;
    persist::keep_upload("customRoom", &file);
    uploaded();
    Ok(format!("Loaded custom room IR: {name}"))
}

async fn own_target(file: J) -> R<String> {
    let name = file.str("name");
    let npy = cores::parse_npy(file.ask("arrayBuffer", &[]).await?).await?;
    persist::use_room_target(&npy, &name);
    persist::keep_upload("userRoomTarget", &file);
    id("ashRoomTargetSelect").set("value", "user");
    uploaded();
    Ok(format!("Loaded user room target FIR: {name} ({} taps)", ash().get("userRoomTargetFir").len()))
}

async fn own_sub(file: J) -> R<String> {
    let name = file.str("name");
    let npy = cores::parse_npy(file.ask("arrayBuffer", &[]).await?).await?;
    persist::use_sub(&npy, &name);
    persist::keep_upload("userSub", &file);
    id("ashLfExtSelect").set("value", "user");
    uploaded();
    Ok(format!("Loaded user LF-extension BRIR: {name} ({} smp/ch)", ash().get("userSubChs").idx(0).len()))
}

/// Export the BRIR of the settings shown: one still being generated is waited for.
fn export_ir() {
    if EXPORTING.replace(true) {
        return;
    }
    spawn(async {
        settled().await;
        export_wav().await;
        EXPORTING.set(false);
    });
}

async fn export_wav() {
    if !state().bool("brirLoaded") {
        generate_shown(Request::default()).await;
    }
    let s = state();
    let float = value_of("ashExportBitDepthSelect") == "32f";
    let Some(file) = cores::wav_4ch(&s.get("brirRawChannels"), sample_rate() as u32, float, true) else {
        return toast("No 4-channel BRIR loaded or synthesized to export.", "warn");
    };
    let mut name = s.get("brirFileName").or("ASH_True_Stereo_4ch.wav".into()).text();
    if !name.to_lowercase().ends_with(".wav") {
        name += ".wav";
    }
    export::download(&export::blob(file, "audio/wav"), &name);
    toast(&format!("Exported 4ch True-Stereo BRIR: {name}"), "success");
}

pub fn init() {
    let restoring = || undo::paused() && !wanted();
    for panel in doc().all("[data-drawer-panel=\"room\"]") {
        panel.on("change", |e| if !undo::paused() && e.at("target.type").text() != "file" {
            want();
        });
    }
    // The blind test needs the listener only if it is an uploaded file.
    for place in doc().all("#uiTabBtn-mushra, #mushraStudioSection") {
        for kind in ["pointerdown", "focusin"] {
            place.on_passive(kind, |_| if value_of("ashListenerTypeSelect") == "user_sofa" {
                spawn(data::load_own_listener());
            });
        }
    }
    id("ashSyncCatalogBtn").on("click", |_| data::sync());
    id("ashSpaceCategorySelect").on("change", |_| {
        let before = value_of("ashSpaceSelect");
        data::fill_spaces();
        if !before.is_empty() && before != value_of("ashSpaceSelect") && data::own_room().is_none() && !undo::restoring() {
            persist::announce(&id("ashSpaceSelect"));
        }
    });
    id("ashSpaceSelect").on("change", move |_| if restoring() { data::sync_crossover() } else {
        data::forget_own_room();
        spawn(data::load_room());
    });
    id("unloadRoomBtn").on("click", |_| {
        data::forget_own_room();
        if wanted() {
            spawn(data::load_room());
        }
        changed(0);
        toast("Unloaded the room file. The BRIR uses the room chosen in the Room panel again.", "info");
    });
    id("ashListenerTypeSelect").on("change", |_| data::fill_datasets());
    id("ashDatasetSelect").on("change", |_| data::fill_listeners());
    id("ashListenerSelect").on("change", move |_| if !restoring() { spawn(data::load_listener()) });
    for name in ["ashRoomTargetSelect", "ashDriverEarSelect", "ashLoudnessSelect", "ashLfExtSelect", "ashHpRolloffCheck", "ashLfXoverSlider"] {
        // The session restore sets these too; that alone loads nothing.
        id(name).on("change", move |_| if !restoring() { prefetch() });
    }
    id("ashDirectGainSlider").on("input", |_| {
        text_of("ashDirectGainVal", &format!("{} dB", signed(number("ashDirectGainSlider", -1e3, 1e3, 0.0), 1)));
    });
    id("ashLfXoverSlider").on("input", |_| {
        id("ashLfAutoCheck").set("checked", false);
        text_of("ashLfXoverVal", &format!("{} Hz", value_of("ashLfXoverSlider")));
    });
    id("ashLfAutoCheck").on("change", |_| data::sync_crossover());
    id("ashSpeakerAngleSelect").on("change", |_| {
        if let Ok(angle) = value_of("ashSpeakerAngleSelect").parse::<i32>() {
            id("ashFlAzimSelect").set("value", angle.to_string());
            id("ashFrAzimSelect").set("value", ((360 - angle) % 360).to_string());
        }
    });
    for name in ["ashFlAzimSelect", "ashFrAzimSelect"] {
        id(name).on("change", |_| sync_angle_preset());
    }
    id("advSpatialRes").on("change", |_| fill_elevations());
    fill_elevations();
    sync_angle_preset();

    let storage = win().get("localStorage");
    let relay = id("advCorsProxy");
    if let Some(saved) = storage.call("getItem", args!["ashCorsProxy"]).0.as_string() {
        relay.set("value", saved);
    }
    relay.on("change", move |_| {
        let value = value_of("advCorsProxy");
        if value.trim().is_empty() {
            storage.call("removeItem", args!["ashCorsProxy"]);
        } else {
            storage.call("setItem", args!["ashCorsProxy", value.trim()]);
        }
    });

    upload("ashUserSofaInput", "SOFA parse", own_listener);
    upload("ashCustomRoomInput", "Room IR", own_room);
    upload("ashUserRoomTargetInput", "User room-target .npy", own_target);
    upload("ashUserSubInput", "User LF-extension .npy", own_sub);

    // Sliders and number fields announce a change when they are let go.
    doc().on("change", |e| {
        let el = e.get("target");
        let name = el.str("id");
        let shapes = (name.starts_with("ash") || name.starts_with("adv")) && el.str("type") != "file" && !NOT_IN_BRIR.contains(&name.as_str());
        // The sample rate in the Files panel must not replace a loaded file.
        let foreign = name == "ashSampleRateSelect" && !state().bool("brirProvenance");
        // A speaker dragged on the map and a number being stepped change many times.
        let dragged = name.ends_with("AzimSelect") && !e.bool("isTrusted");
        if shapes && !foreign && !undo::restoring() {
            changed(if dragged || el.str("type") == "number" { 150 } else { 0 });
        }
    });
    // "Export IR" in the Room panel and "BRIR WAV" in the Files panel.
    for name in ["ashSynthesizeBtn", "ashExport4chBtn"] {
        id(name).on("click", |_| export_ir());
    }

    expose_async("synthesizeAsh4chBrir", |[opts, ..]| async move {
        let dirs = opts.get("captureDirs");
        let request = Request {
            auto: None,
            background: opts.bool("background"),
            capture: (dirs.len() > 0).then(|| (dirs, opts.get("capturePairGainsDb"))),
            progress: None,
        };
        Ok(generate_shown(request).await.into())
    });
    expose_async("wantAshDatasets", |_| async {
        let _ = want().wait().await;
        DONE
    });
    expose_async("captureSpeakerPairs", |[dirs, gains, rate, progress, everywhere, ..]| async move {
        let report: Option<Progress> = progress.is_fn().then(|| Rc::new(move |share: f64, label: &str| {
            progress.invoke(args![share, label]);
        }) as Progress);
        Ok(capture_pairs(dirs, gains, rate.num(), everywhere.truthy(), report).await?.into())
    });
    win().set("ashDatasetsWanted", NULL);
}
