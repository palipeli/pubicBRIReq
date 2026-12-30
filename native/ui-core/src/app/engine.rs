//! The audio graph: files and live input through the DSP chain to the output, the
//! crossfade from one chain to the next, and the tick that drives all meters.
//!
//! `window.audioEngine` holds the nodes, for the islands, the console and tests.

use std::{cell::{Cell, RefCell}, rc::Rc};

use app_core::live as rules;
use gloo_timers::callback::Timeout;

use wasm_bindgen::{closure::Closure, JsCast};

use super::{briq::{self, Branch, Options}, live, mushra, quick, surround};
use crate::{args, js::*, layout::tab_is, meters, obj, spectrum};

thread_local! {
    static MAIN: RefCell<Option<Rc<Branch>>> = const { RefCell::new(None) };
    static BINAURAL: RefCell<Option<Rc<Branch>>> = const { RefCell::new(None) };
    static MAIN_TURN: Cell<u32> = const { Cell::new(0) };
    static BINAURAL_TURN: Cell<u32> = const { Cell::new(0) };
    static REBUILD: Cell<Option<Timeout>> = const { Cell::new(None) };
    static TICK: Cell<Option<i32>> = const { Cell::new(None) };
    /// One callback for all ticks, not a new one for each.
    static TICK_CALL: Closure<dyn FnMut()> = Closure::wrap(Box::new(tick) as Box<dyn FnMut()>);
    static TICKING: Cell<bool> = const { Cell::new(false) };
    static MAIN_CONNECTED: Cell<bool> = const { Cell::new(true) };
    /// The core's limiter, once it has taken over.
    static LIMITER: RefCell<Option<Rc<briq::Node>>> = const { RefCell::new(None) };
    static LIMITER_COMING: Cell<bool> = const { Cell::new(false) };
    static LIMITER_TIMER: Cell<Option<Timeout>> = const { Cell::new(None) };
    static LIMITER_PENDING: RefCell<Option<(Rc<briq::Node>, J)>> = const { RefCell::new(None) };
    /// Counts the changes of the output's wiring.
    static WIRED: Cell<u32> = const { Cell::new(0) };
    static METER: Cell<Meter> = const { Cell::new(Meter { was_playing: false, spectrum: false, last: 0.0, audible: 0.0, text: 0.0 }) };
}

#[derive(Clone, Copy)]
struct Meter {
    was_playing: bool,
    spectrum: bool,
    last: f64,
    audible: f64,
    text: f64,
}

pub fn audio_el() -> J {
    win().get("audioEl")
}

pub fn ctx() -> Option<J> {
    engine().get("ctx").opt()
}

pub fn file_playing() -> bool {
    quick::file_playing()
}

pub fn spatial_playing() -> bool {
    quick::spatial_playing()
}

fn playing() -> bool {
    live::active() || spatial_playing() || (file_playing() && quick::engine(|e| e.track_loaded()) == Some(true))
}

/// Ramp an AudioParam without a click.
pub fn glide(node: &J, value: f64, seconds: f64) {
    if let (Some(ctx), true) = (ctx(), node.some()) {
        node.get("gain").call("setTargetAtTime", args![value, ctx.f64("currentTime"), seconds]);
    }
}

pub fn db_gain(db: f64) -> f64 {
    10f64.powf(db / 20.0)
}

pub fn mm_ss(seconds: f64) -> String {
    let s = if seconds.is_finite() && seconds >= 0.0 { seconds as u64 } else { 0 };
    format!("{:02}:{:02}", s / 60, s % 60)
}

fn final_output(e: &J) -> J {
    e.get(if e.bool("limiterEnabled") { "limiterNode" } else { "outputGainNode" })
}

/// The spectrum's analyser runs only while the graph shows it.
pub fn sync_fft_tap() {
    let want = tab_is("analyze") && !quick::hidden() && quick::state(|s| s.curves().live_fft()) == Some(true);
    if quick::engine(|e| e.fft_tap() == want || e.ctx().is_none() || e.fft().is_none()) != Some(false) {
        return;
    }
    let e = engine();
    let fft = e.get("fftAnalyser");
    if want {
        final_output(&e).call("connect", args![&fft]);
    } else {
        e.get("outputGainNode").call("disconnect", args![&fft]);
        e.get("limiterNode").call("disconnect", args![&fft]);
    }
    e.set("fftTapConnected", want);
}

/// The level analysers run only while something plays and meters are in view.
pub fn sync_meter_tap() {
    let want = !tab_is("mushra") && playing() && !quick::hidden();
    if quick::engine(|e| e.meter_tap() == want || e.ctx().is_none()) != Some(false) {
        return;
    }
    let e = engine();
    let splitter = e.get("meterSplitter");
    if !splitter.truthy() {
        return;
    }
    if want {
        final_output(&e).call("connect", args![&splitter]);
    } else {
        let _ = e.get("outputGainNode").try_call("disconnect", args![&splitter]);
        let _ = e.get("limiterNode").try_call("disconnect", args![&splitter]);
    }
    for (i, name) in ["analyserL", "analyserR"].iter().enumerate() {
        if want {
            splitter.call("connect", args![e.get(name), i as u32]);
        } else {
            let _ = splitter.try_call("disconnect", args![e.get(name)]);
        }
    }
    e.set("meterTapConnected", want);
}

fn browser_limiter(ctx: &J) -> J {
    let limiter = ctx.call("createDynamicsCompressor", &[]);
    for (name, value) in [("threshold", -0.5), ("knee", 0.0), ("ratio", 20.0), ("attack", 0.001), ("release", 0.06)] {
        limiter.get(name).set("value", value);
    }
    limiter
}

fn call_own_limiter() {
    if engine().bool("limiterEnabled") && LIMITER.with_borrow(Option::is_none) && !LIMITER_COMING.replace(true) {
        spawn(own_limiter());
    }
}

/// The browser's limiter acts at once, but costs as much as half the effects. The core's
/// own gives the same sound: it runs along unheard until its look-ahead and its gain are
/// those of the other, and then takes its place.
async fn own_limiter() {
    const ALONG_MS: u32 = 1000;
    let Some(ctx) = ctx() else { return LIMITER_COMING.set(false) };
    let turn = WIRED.get();
    let node = match briq::limiter(&ctx).await {
        Ok(node) => node,
        Err(e) => {
            LIMITER_COMING.set(false);
            return super::toast::show(&format!("The browser's limiter stays on: {}", message(&e)), "warn", Some("limiterToast"));
        }
    };
    let again = |node: Rc<briq::Node>| {
        node.close();
        LIMITER_COMING.set(false);
        call_own_limiter();
    };
    if turn != WIRED.get() {
        return again(node);
    }
    let unheard = ctx.call("createGain", &[]);
    unheard.get("gain").set("value", 0.0);
    engine().get("outputGainNode").call("connect", args![&node.js]);
    node.js.call("connect", args![&unheard]);
    unheard.call("connect", args![ctx.get("destination")]);
    LIMITER_PENDING.set(Some((node, unheard)));
    LIMITER_TIMER.set(Some(Timeout::new(ALONG_MS, move || {
        let Some((node, unheard)) = LIMITER_PENDING.take() else {
            LIMITER_COMING.set(false);
            return;
        };
        unheard.call("disconnect", &[]);
        if turn != WIRED.get() {
            node.close();
            LIMITER_COMING.set(false);
            call_own_limiter();
            return;
        }
        node.js.call("disconnect", &[]);
        let e = engine();
        e.get("limiterNode").call("disconnect", &[]);
        e.set("limiterNode", &node.js);
        LIMITER.set(Some(node));
        LIMITER_COMING.set(false);
        wire_output();
    })));
}

fn close_limiter() {
    LIMITER_TIMER.set(None);
    if let Some((pending, unheard)) = LIMITER_PENDING.take() {
        unheard.call("disconnect", &[]);
        pending.close();
    }
    LIMITER_COMING.set(false);
    if let Some(own) = LIMITER.take() {
        own.close();
    }
    engine().set("limiterNode", NULL);
}

pub fn wire_output() {
    let e = engine();
    let Some(ctx) = ctx() else { return };
    let gain = e.get("outputGainNode");
    gain.call("disconnect", &[]);
    e.get("limiterNode").call("disconnect", &[]);
    e.set("fftTapConnected", false);
    WIRED.set(WIRED.get() + 1);
    if e.bool("limiterEnabled") {
        if !e.get("limiterNode").truthy() {
            e.set("limiterNode", browser_limiter(&ctx));
        }
        gain.call("connect", args![e.get("limiterNode")]);
        call_own_limiter();
    } else {
        close_limiter();
    }
    let out = final_output(&e);
    out.call("connect", args![ctx.get("destination")]);
    e.set("meterTapConnected", false);
    sync_meter_tap();
    sync_fft_tap();
}

/// Sample rate and latency hint of the Live tab; they apply when the context is made.
pub fn ctx_prefs() -> (f64, &'static str) {
    let saved = win().get("localStorage").call("getItem", args!["pubic.settings.v1"]).0.as_string();
    let settings = saved.and_then(|t| serde_json::from_str(&t).ok());
    let (rate, hint) = rules::ctx_prefs(settings.as_ref());
    (rate as f64, ["interactive", "playback", "balanced", "default"].get(hint as usize).copied().unwrap_or("interactive"))
}

fn new_context() -> R {
    let w = win();
    let class = w.get("AudioContext").or(w.get("webkitAudioContext"));
    let (rate, hint) = ctx_prefs();
    let options = obj! { "latencyHint" => hint, "sampleRate" => rate };
    // The audio thread wakes once per quantum and once per device buffer, which costs
    // more than the DSP. The convolver runs in step with the quantum and adds no
    // latency of its own, so both can be 512 frames and the sound still comes sooner
    // than with 256 and a convolver block of 1024 (tests/live-latency.py). A shorter
    // "IR latency" keeps them short.
    if w.at("BaseAudioContext.prototype").has("renderQuantumSize") {
        let short = briq::wanted_latency(super::brir::ir_stage(&state().get("preset")).map(|s| s.lt).as_ref()).clamp(256, 512) as f64;
        let (quantum, device) = match hint { "balanced" => (1024.0, 512.0), "playback" => (1024.0, 1024.0), _ => (short, short) };
        let scale = if rate > 48000.0 { 2.0 } else { 1.0 };
        options.set("renderSizeHint", quantum * scale);
        // In seconds: Chrome's own sizes for the names do not match the quantum.
        if hint != "default" {
            options.set("latencyHint", device * scale / rate);
        }
    }
    let ctx = class.construct(args![&options]).or_else(|_| {
        options.delete("sampleRate");
        class.construct(args![&options])
    }).or_else(|_| class.construct(&[]))?;
    engine().set("ctxPrefsApplied", obj! {
        "sampleRate" => ctx.get("sampleRate"), "latencyHint" => hint,
        "renderQuantumSize" => ctx.get("renderQuantumSize").opt().unwrap_or(NULL),
    });
    Ok(ctx)
}

/// The context with its graph, made on first use. Resuming it is up to the caller.
pub fn ensure() -> R {
    if let Some(ctx) = ctx() {
        return Ok(ctx);
    }
    let e = engine();
    let ctx = new_context()?;
    e.set("ctx", &ctx);
    let gain = |name: &str, value: f64| {
        let g = ctx.call("createGain", &[]);
        g.get("gain").set("value", value);
        e.set(name, &g);
        g
    };
    let source = ctx.try_call("createMediaElementSource", args![audio_el()]).unwrap_or_else(|_| {
        // The element stays bound to the first context: after a recovery files are
        // silent until a reload, live input works.
        e.set("mediaSourceIsDummy", true);
        gain("mediaSource", 0.0)
    });
    e.set("mediaSource", &source);
    let on = e.bool("dspActive") as u8 as f64;
    let input = gain("dspInputBus", 1.0);
    // Player volume (Tracks & Spatial) is separated from Live input volume:
    // fileInputBus carries the player gain for analyzer tracks, liveInputBus carries
    // the independent live output gain, and outputGainNode stays unity as the sum bus.
    let player_gain = if e.bool("muted") { 0.0 } else { db_gain(e.f64("outputGainDb")) };
    let (files, live) = (gain("fileInputBus", player_gain), gain("liveInputBus", live::output_gain_linear()));
    let binaural = gain("binauralBus", 1.0);
    let (dry, dsp) = (gain("dryBypassGain", 1.0 - on), gain("dspMasterGain", on));
    let out = gain("outputGainNode", 1.0);
    e.set("meterSplitter", ctx.call("createChannelSplitter", args![2]));
    for (name, size) in [("analyserL", 512), ("analyserR", 512), ("fftAnalyser", 8192)] {
        let a = ctx.call("createAnalyser", &[]);
        a.set("fftSize", size);
        e.set(name, a);
    }
    e.set("meterTapConnected", false);
    let connect = |from: &J, to: &J| {
        from.call("connect", args![to]);
    };
    wire_file_player();
    for bus in [&files, &live] {
        connect(bus, &dry);
        connect(bus, &input);
    }
    connect(&binaural, &dry);
    if on == 0.0 {
        connect(&dry, &out);
    }
    connect(&dsp, &out);
    wire_output();
    text_of("audioCtxRateBadge", &format!("AudioCtx: {} kHz", fix(ctx.f64("sampleRate") / 1000.0, 1)));
    wake_meters();
    spawn(rebuild());
    Ok(ctx)
}

/// Chrome runs every connected node, silent or not: the file player is connected only
/// while its element has a file (`controls::wake`).
pub fn wire_file_player() {
    let (e, loaded) = (engine(), !audio_el().str("src").is_empty());
    let source = e.get("mediaSource");
    if source.some() {
        if loaded {
            source.call("connect", args![e.get("fileInputBus")]);
        } else {
            source.call("disconnect", &[]);
        }
    }
}

/// The effects on or off, without a click. The way around them is connected only while
/// they are off or fading.
pub fn fade_dsp(on: bool) {
    let e = engine();
    let (dry, out) = (e.get("dryBypassGain"), e.get("outputGainNode"));
    if dry.some() {
        if on {
            after(300, move || {
                if engine().bool("dspActive") {
                    dry.call("disconnect", args![&out]);
                }
            });
        } else {
            dry.call("connect", args![&out]);
        }
    }
    glide(&e.get("dspMasterGain"), on as u8 as f64, 0.012);
    glide(&e.get("dryBypassGain"), !on as u8 as f64, 0.012);
}

/// Close a context that no longer sounds and make a new one. The caller reattaches
/// the live input and the output device.
pub async fn recreate() -> R {
    let e = engine();
    for branch in [MAIN.take(), BINAURAL.take()].into_iter().flatten() {
        branch.dispose();
    }
    close_limiter();
    spectrum::reset();
    WIRED.set(WIRED.get() + 1);
    if let Some(old) = ctx().filter(|c| c.str("state") != "closed") {
        // A stuck renderer must not hold this up.
        let close = Box::pin(async move { old.ask("close", &[]).await });
        futures_util::future::select(close, Box::pin(sleep(3000))).await;
    }
    BINAURAL_TURN.set(BINAURAL_TURN.get() + 1);
    MAIN_TURN.set(MAIN_TURN.get() + 1);
    for name in [
        "ctx", "mediaSource", "dspInputBus", "fileInputBus", "liveInputBus", "binauralBus", "binauralBranch", "dryBypassGain",
        "dspMasterGain", "outputGainNode", "limiterNode", "meterSplitter", "analyserL", "analyserR", "fftAnalyser",
        "activeBranch", "engineInfo", "ctxPrefsApplied", "brirBufferCache",
    ] {
        e.set(name, NULL);
    }
    for name in ["meterTapConnected", "fftTapConnected", "mediaSourceIsDummy"] {
        e.set(name, false);
    }
    e.set("brirBufferCacheKey", "");
    stop_tick();
    TICKING.set(false);
    MAIN_CONNECTED.set(true);
    crate::live_island::sync_timer();
    ensure()
}

/// Disconnect the main DSP branch when every input bypasses it (e.g. surround takes both
/// files and live input), keeping `audioEngine.activeBranch` intact.
pub fn set_main_connected(connected: bool) {
    if MAIN_CONNECTED.replace(connected) == connected {
        return;
    }
    let e = engine();
    let dsp = e.get("dspMasterGain");
    if !dsp.truthy() {
        return;
    }
    if let Some(main) = MAIN.with_borrow(Clone::clone) {
        if connected {
            main.output.call("connect", args![&dsp]);
        } else {
            let _ = main.output.try_call("disconnect", args![&dsp]);
        }
    }
}

/// Crossfade from one chain to the next (either may be missing).
fn swap(bus: &str, old: Option<Rc<Branch>>, new: Option<&Branch>) {
    const FADE: f64 = 0.025;
    let e = engine();
    let Some(ctx) = ctx() else { return };
    let (bus_name, bus, at) = (bus, e.get(bus), ctx.f64("currentTime"));
    let fade = |branch: &Branch, from: J, to: f64| {
        let gain = branch.output.get("gain");
        gain.call("cancelScheduledValues", args![at]);
        gain.call("setValueAtTime", args![from, at]);
        gain.call("linearRampToValueAtTime", args![to, at + FADE]);
    };
    if let Some(new) = new {
        bus.call("connect", args![&new.input]);
        if bus_name != "dspInputBus" || MAIN_CONNECTED.get() {
            new.output.call("connect", args![e.get("dspMasterGain")]);
        }
        fade(new, 0.0.into(), 1.0);
    }
    if let Some(old) = old {
        fade(&old, old.output.at("gain.value"), 0.0);
        after(60, move || {
            bus.call("disconnect", args![&old.input]);
            old.dispose();
        });
    }
}

/// The chain for sound that is binaural already (briq-surround, spatial player): the
/// same effects without the BRIR. It exists only while something needs it.
pub async fn sync_binaural() {
    let Some(ctx) = ctx() else { return };
    let turn = BINAURAL_TURN.get() + 1;
    BINAURAL_TURN.set(turn);
    let old = BINAURAL.with_borrow(Clone::clone);
    let mut new = None;
    if spatial_playing() || surround::wired() {
        if let Some(old) = &old {
            if old.patch(&ctx, false).await {
                return;
            }
        }
        match briq::build(&ctx, None, None, Options { bypass_brir: true, ..Default::default() }).await {
            Ok(branch) => new = Some(Rc::new(branch)),
            Err(e) => return super::toast::show(&format!("Effects for spatial/surround sound unavailable: {}", message(&e)), "error", Some("dspErrorToast")),
        }
    }
    if turn != BINAURAL_TURN.get() {
        if let Some(new) = new {
            new.dispose();
        }
        return;
    }
    let old = BINAURAL.replace(new.clone());
    engine().set("binauralBranch", new.as_ref().map_or(NULL, |b| b.js.clone()));
    if old.is_some() || new.is_some() {
        swap("binauralBus", old, new.as_deref());
    }
}

fn show_summary(text: &str) {
    text_of("audioDspChainSummary", text);
    text_of("liveDspChainSummary", text);
}

/// Bring the chain up to date with the state: by new parameters if that is enough,
/// else by a new node. If that fails the old one goes on.
pub async fn rebuild() {
    let Some(ctx) = ctx() else { return };
    let e = engine();
    let turn = MAIN_TURN.get() + 1;
    MAIN_TURN.set(turn);
    e.set("rebuildSeq", turn);
    let audition = mushra::audition();
    let old = MAIN.with_borrow(Clone::clone);
    if let (None, Some(old)) = (&audition, &old) {
        if old.patch(&ctx, true).await && turn == MAIN_TURN.get() {
            show_summary(&old.summary);
            surround::sync_wiring();
            sync_binaural().await;
            return;
        }
    }
    let (preset, source, match_gain_db) = match audition {
        Some(a) => (Some(a.preset), a.source, a.gain_db),
        None => (None, None, 0.0),
    };
    let built = briq::build(&ctx, preset, source, Options { bypass_brir: false, match_gain_db }).await;
    if turn != MAIN_TURN.get() {
        if let Ok(late) = built {
            late.dispose();
        }
        return;
    }
    let new = match built {
        Ok(branch) => Rc::new(branch),
        Err(err) => {
            let reason: String = message(&err).chars().take(120).collect();
            let text = format!("DSP error (briq): {reason}{}", if old.is_some() { " — previous chain kept" } else { "" });
            e.set("engineInfo", obj! { "kind" => "error", "version" => "briq 1.0.0", "reason" => reason });
            warn(&text, &err);
            super::toast::show(&text, "error", Some("dspErrorToast"));
            return show_summary(&text);
        }
    };
    swap("dspInputBus", MAIN.replace(Some(new.clone())), Some(&new));
    e.set("activeBranch", &new.js);
    show_summary(&new.summary);
    surround::sync_wiring();
    surround::ensure_stage();
    sync_binaural().await;
}

/// Rebuild soon; one for a burst of changes.
pub fn schedule() {
    if ctx().is_some() {
        REBUILD.set(Some(Timeout::new(45, || spawn(rebuild()))));
    }
}

fn stop_tick() {
    if let (Some(timer), Some(w)) = (TICK.take(), web_sys::window()) {
        w.clear_timeout_with_handle(timer);
    }
}

fn next_tick(ms: i32) {
    stop_tick();
    TICK_CALL.with(|f| {
        let timer = web_sys::window().and_then(|w| w.set_timeout_with_callback_and_timeout_and_arguments_0(f.as_ref().unchecked_ref(), ms).ok());
        TICK.set(timer);
    });
}

pub fn is_ticking() -> bool {
    TICKING.get()
}

pub fn wake_meters() {
    if ctx().is_some() && !TICKING.replace(true) {
        METER.set(Meter { was_playing: false, audible: now(), ..METER.get() });
        crate::live_island::sync_timer();
        next_tick(0);
    }
}

const CLIPPED: &str = "lg-pill px-2.5 py-1 text-[10px] font-mono font-bold bg-rose-500/40 border-rose-300/60 text-rose-100 shrink-0 transition";

/// One meter frame. All readouts and the Live icon change in the same page redraw,
/// texts five times a second. Stops when nothing plays; `wake_meters` starts it.
fn tick() {
    TICK.set(None);
    let at = now();
    let has_ctx = quick::engine(|e| {
        if e.ctx().is_none() {
            return false;
        }
        e.set_last_meter(at);
        true
    }) == Some(true);
    if !has_ctx {
        TICKING.set(false);
        crate::live_island::sync_timer();
        return;
    }
    let mut m = METER.get();
    let (playing, hidden) = (playing(), quick::hidden());
    let repaint = at - m.text >= 190.0 || !playing;
    if repaint {
        m.text = at;
    }
    // Before they are read.
    sync_fft_tap();
    sync_meter_tap();
    // Once more after the end, for the resting state. Skip fetching analyser handles when hidden.
    if (playing || m.was_playing) && !hidden {
        m.was_playing = playing;
        let (left, right) = quick::engine(|e| (e.left(), e.right())).unwrap_or((None, None));
        let peak = meters::draw([left.as_ref(), right.as_ref()], !tab_is("mushra"), repaint);
        if peak > 3.2e-5 {
            m.audible = at;
        }
        if peak >= 0.99 && quick::engine(|e| e.clipped()) == Some(false) {
            engine().set("clipped", true);
            id("audioClipLed").set("className", CLIPPED);
            id("liveClipLed").set("className", format!("{CLIPPED} cursor-pointer"));
        }
    }
    meters::turn_icon(hidden);
    live::meter_tick(at, repaint);
    if playing {
        live::detect_wedge(at);
    }
    if spatial_playing() {
        crate::spatial::tick();
    }
    // It fades out after playback. Only fetch the FFT analyser handle when drawing or fading.
    let show = !hidden && quick::engine(|e| e.fft_tap()) == Some(true) || (!playing && m.spectrum);
    if show || m.spectrum {
        let fft = if show { quick::engine(|e| e.fft()).flatten() } else { None };
        m.spectrum = spectrum::draw(fft.as_ref(), playing, (at - m.last).min(200.0));
    }
    m.last = at;
    METER.set(m);
    if !playing && !m.was_playing && !m.spectrum {
        TICKING.set(false);
        crate::live_island::sync_timer();
        return;
    }
    let background = hidden || !quick::focused();
    let gap = rules::meter_gap_ms(live::meter_fps(), background, playing && at - m.audible > 2000.0);
    next_tick(gap.max(1.0) as i32);
}

pub fn init_state() {
    let w = win();
    let e = J::object();
    for name in ["ctx", "activeBranch", "binauralBranch", "engineInfo", "fftAnalyser", "limiterNode", "brirBufferCache", "objectUrl"] {
        e.set(name, NULL);
    }
    for name in ["limiterEnabled", "muted", "clipped", "trackLoaded", "meterTapConnected", "fftTapConnected", "isScrubbing"] {
        e.set(name, false);
    }
    e.set("dspActive", true);
    e.set("outputGainDb", 0.0);
    e.set("brirBufferCacheKey", "");
    e.set("tracks", js_sys::Array::new());
    e.set("activeTrackIdx", -1);
    e.set("rebuildSeq", 0);
    w.set("audioEngine", e);
    w.set("audioEl", id("dspAudioElement"));
}

pub fn init() {
    let plain: [(&str, fn()); 5] = [
        ("syncFftTap", sync_fft_tap),
        ("syncMeterTap", sync_meter_tap),
        ("wireOutputStage", wire_output),
        ("scheduleAudioDspUpdate", schedule),
        ("wakeAudioMeterLoop", wake_meters),
    ];
    for (name, f) in plain {
        expose(name, move |_| {
            f();
            DONE
        });
    }
    expose("ensureAudioContextInitialized", |_| ensure().map(Into::into));
    expose_async("rebuildAudioDspChain", |_| async {
        rebuild().await;
        DONE
    });
    expose_async("syncBinauralChain", |_| async {
        sync_binaural().await;
        DONE
    });
}
