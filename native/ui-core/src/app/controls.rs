//! The player bar and the track list behind it.
//!
//! A track in the `<audio>` element costs 10 to 15 MB of decoder and buffers even
//! when silent, most of it for good. So one of known length is only shown ("parked"
//! at a position) until it is played, and again during live input.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;

use wasm_bindgen::JsCast;
use web_sys::{CanvasGradient, CanvasRenderingContext2d, HtmlCanvasElement};

use super::{engine::{self, audio_el, db_gain, glide, mm_ss}, files, live, mushra};
use crate::{args, js::*, layout::tab_is, obj};

const SCRUB_W: f64 = 256.0;
const SCRUB_H: f64 = 2.0;

thread_local! {
    static PARKED: Cell<Option<f64>> = const { Cell::new(None) };
    static SOURCE: RefCell<String> = RefCell::new("tracks".into());
    static SCRUB_MAIN: RefCell<(i32, String)> = RefCell::new((-1, String::new()));
    static SCRUB_MUSHRA: RefCell<(i32, String)> = RefCell::new((-1, String::new()));
    static SCRUB_CTX: RefCell<HashMap<&'static str, (CanvasRenderingContext2d, CanvasGradient)>> = RefCell::new(HashMap::new());
}

/// Paint a seek-bar canvas fill (256x2 stretched via CSS) with zero DOM style/layout/compositor updates.
pub fn paint_scrub(name: &'static str, share: f64) {
    let share = share.clamp(0.0, 1.0);
    SCRUB_CTX.with_borrow_mut(|map| {
        let entry = map.entry(name).or_insert_with(|| {
            let canvas: HtmlCanvasElement = doc().call("getElementById", args![name]).0.unchecked_into();
            let ctx: CanvasRenderingContext2d = canvas.get_context("2d").unwrap().unwrap().unchecked_into();
            let grad = ctx.create_linear_gradient(0.0, 0.0, SCRUB_W, 0.0);
            let _ = grad.add_color_stop(0.0, "#67e8f9");
            let _ = grad.add_color_stop(0.5, "#38bdf8");
            let _ = grad.add_color_stop(1.0, "#818cf8");
            (ctx, grad)
        });
        let (ctx, grad) = entry;
        ctx.clear_rect(0.0, 0.0, SCRUB_W, SCRUB_H);
        let w = (share * SCRUB_W).round();
        if w > 0.0 {
            ctx.set_fill_style(grad);
            ctx.fill_rect(0.0, 0.0, w, SCRUB_H);
        }
    });
}

/// Active universal player bar source: `"tracks"` or `"spatial"`.
pub fn player_source() -> String {
    SOURCE.with_borrow(Clone::clone)
}

pub fn set_player_source(source: &str) {
    let next = if source == "spatial" { "spatial" } else { "tracks" };
    SOURCE.with_borrow_mut(|s| {
        if s != next {
            s.clear();
            s.push_str(next);
        }
    });
    win().set("__playerSource", next);
    let section = id("audioPlayerSection");
    if section.some() {
        section.call("setAttribute", args!["data-player-source", next]);
    }
    id("playerSourceTracksBtn").call("setAttribute", args!["aria-pressed", if next == "tracks" { "true" } else { "false" }]);
    id("playerSourceSpatialBtn").call("setAttribute", args!["aria-pressed", if next == "spatial" { "true" } else { "false" }]);
    sync_source_ui();
}

/// Keep the universal source switcher's activity dots in sync.
pub fn sync_source_ui() {
    let tracks_state = if engine::file_playing() {
        "playing"
    } else if engine().bool("trackLoaded") {
        "loaded"
    } else {
        "idle"
    };
    let spatial_state = if engine::spatial_playing() {
        "playing"
    } else if crate::spatial::has_track() {
        "loaded"
    } else {
        "idle"
    };
    let t_dot = id("playerSourceTracksDot");
    if t_dot.some() {
        t_dot.call("setAttribute", args!["data-active", tracks_state]);
    }
    let s_dot = id("playerSourceSpatialDot");
    if s_dot.some() {
        s_dot.call("setAttribute", args!["data-active", spatial_state]);
    }
}

/// Shared player volume state `(db, muted)` for both analyzer tracks and Spatial audio.
pub fn player_volume() -> (f64, bool) {
    let e = engine();
    (e.f64("outputGainDb"), e.bool("muted"))
}

/// Update the shared player volume (e.g. from Spatial shortcuts or state sync).
pub fn set_player_volume(db: f64, unmute: bool) {
    let db = db.clamp(-60.0, 12.0);
    let e = engine();
    let changed = (e.f64("outputGainDb") - db).abs() > 1e-9 || (unmute && e.bool("muted"));
    e.set("outputGainDb", db);
    if unmute {
        e.set("muted", false);
    }
    let slider = id("audioOutputVolSlider");
    if slider.some() && doc().get("activeElement") != slider {
        slider.set("value", num_text(db));
    }
    if changed {
        sync_volume_inner(false);
    }
}

fn tracks() -> J {
    engine().get("tracks")
}

fn current_index() -> i32 {
    engine().f64_or("activeTrackIdx", -1.0) as i32
}

pub fn current() -> Option<J> {
    usize::try_from(current_index()).ok().and_then(|i| tracks().idx(i).opt())
}

fn duration() -> f64 {
    let d = audio_el().f64("duration");
    if d.is_finite() && d > 0.0 { d } else { current().map_or(0.0, |t| t.f64_or("seconds", 0.0)) }
}

fn unload_element() {
    let el = audio_el();
    el.call("removeAttribute", args!["src"]);
    el.call("load", &[]);
    engine::wire_file_player();
}

pub fn park() {
    let el = audio_el();
    if PARKED.get().is_some() || !el.bool("paused") || el.str("src").is_empty() || !live::active() {
        return;
    }
    PARKED.set(Some(el.f64("currentTime")));
    unload_element();
}

pub async fn wake() -> R<()> {
    let (Some(_), Some(track)) = (PARKED.get(), current()) else { return Ok(()) };
    let file = file_of(&track).await?;
    let Some(at) = PARKED.get().filter(|_| current().as_ref() == Some(&track)) else { return Ok(()) };
    if !track.bool("url") {
        track.set("url", win().get("URL").try_call("createObjectURL", args![file])?);
    }
    let el = audio_el();
    engine().set("objectUrl", track.get("url"));
    el.set("src", track.get("url"));
    engine::wire_file_player();
    el.set("currentTime", at);
    PARKED.set(None);
    Ok(())
}

pub fn seek(seconds: f64) {
    if PARKED.get().is_none() {
        audio_el().set("currentTime", seconds);
    } else {
        PARKED.set(Some(seconds));
        show_position(seconds / duration().max(1e-9), duration());
    }
}

/// The track's file. The bundled one has a `source` to load instead.
pub async fn file_of(track: &J) -> R {
    if !track.bool("file") {
        if !track.bool("loading") {
            let t = track.clone();
            track.set("loading", wasm_bindgen_futures::future_to_promise(async move {
                let loaded = load(&t).await;
                t.set("loading", NULL);
                t.set("file", loaded?);
                DONE
            }));
        }
        track.get("loading").wait().await?;
    }
    Ok(track.get("file"))
}

async fn load(track: &J) -> R {
    let res = win().ask("fetch", args![track.get("source")]).await?;
    if !res.bool("ok") {
        return Err(error(&format!("{}: {}", track.str("name"), res.f64("status"))));
    }
    let blob = res.ask("blob", &[]).await?;
    win().get("File").construct(args![crate::arr![blob], track.get("name"), obj! { "type" => track.get("type") }])
}

pub fn sync_icons() {
    let playing = engine::file_playing();
    id("iconPlay").class("hidden", playing);
    id("iconPause").class("hidden", !playing);
    id("audioTrackDot").set("className", if playing {
        "w-2.5 h-2.5 rounded-full bg-emerald-400 shadow-[0_0_10px_rgba(52,211,153,0.9)] shrink-0"
    } else if engine().bool("trackLoaded") {
        "w-2.5 h-2.5 rounded-full bg-sky-400 shrink-0"
    } else {
        "w-2.5 h-2.5 rounded-full bg-slate-500 shrink-0"
    });
    text_of("mushraPlayPauseBtn", if playing { "Pause Track" } else { "Play Track" });
    sync_source_ui();
}

fn changed() {
    win().call("onAudioTracksChanged", &[]);
}

/// Everything that names the tracks: the title (itself a select), the blind test's
/// select and the list in the Files drawer.
fn sync_names() {
    let list: Vec<J> = tracks().iter().collect();
    let (active, n) = (current_index(), list.len());
    text_of("audioTrackName", &match current() {
        None => "No track loaded".into(),
        Some(t) if n > 1 => format!("[{}/{n}] {}", active + 1, t.str("name")),
        Some(t) => t.str("name"),
    });
    let top = id("audioTrackSelect");
    top.set("disabled", n == 0);
    let fill = |select: &J, label: &dyn Fn(usize, &J) -> String| {
        select.set("textContent", "");
        for (i, t) in list.iter().enumerate() {
            let on = i as i32 == active;
            if let Ok(option) = win().get("Option").construct(args![label(i, t), i as u32, on, on]) {
                select.call("appendChild", args![option]);
            }
        }
    };
    fill(&top, &|i, t| format!("{}. {}", i + 1, t.str("name")));
    let blind = id("mushraTrackSelect");
    fill(&blind, &|i, t| format!("Track {}/{n}: {}", i + 1, t.str("name")));
    if n == 0 {
        if let Ok(option) = win().get("Option").construct(args!["No track loaded", "-1"]) {
            blind.call("appendChild", args![option]);
        }
    }
    changed();
}

fn show_length() {
    for name in ["audioDuration", "mushraDuration"] {
        text_of(name, &mm_ss(duration()));
    }
}

fn scrubber_is_interactive(el: &J) -> bool {
    engine().bool("isScrubbing") || el.call("matches", args![":hover, :focus-visible"]).truthy()
}

fn show_position(share: f64, duration: f64) {
    let share = share.clamp(0.0, 1.0);
    let step = round(share * 1000.0) as i32;
    let time_text = mm_ss(share * duration);
    let update = |slot: &'static std::thread::LocalKey<RefCell<(i32, String)>>, fill: &'static str, scrubber: &str, time: &str| {
        let (step_changed, time_changed) = slot.with_borrow_mut(|(prev_step, prev_time)| {
            let sc = *prev_step != step || step == 0;
            let tc = *prev_time != time_text;
            if sc {
                *prev_step = step;
            }
            if tc {
                prev_time.clear();
                prev_time.push_str(&time_text);
            }
            (sc, tc)
        });
        if step_changed {
            paint_scrub(fill, share);
            let scrub_el = id(scrubber);
            if step == 0 || scrubber_is_interactive(&scrub_el) {
                scrub_el.set("value", step.to_string());
            }
        }
        if time_changed {
            text_of(time, &time_text);
        }
    };
    update(&SCRUB_MAIN, "audioScrubFill", "audioScrubber", "audioCurrentTime");
    if tab_is("mushra") || share == 0.0 {
        update(&SCRUB_MUSHRA, "mushraScrubFill", "mushraScrubber", "mushraCurrentTime");
    }
}

fn enable_scrubbers(on: bool) {
    for name in ["audioScrubber", "mushraScrubber"] {
        id(name).set("disabled", !on);
    }
    id("unloadAudioBtn").class("hidden", !on);
}

async fn select(i: i32, keep_playing: bool) -> R<()> {
    if i < 0 || i as usize >= tracks().len() {
        return Ok(());
    }
    if keep_playing && !tab_is("spatial") {
        set_player_source("tracks");
    }
    let was_playing = keep_playing && engine::file_playing();
    engine().set("activeTrackIdx", i);
    // Decoded tracks are large; the others decode again when needed.
    for (n, track) in tracks().iter().enumerate() {
        if n as i32 != i {
            track.set("decodedBuffer", NULL);
        }
    }
    let track = tracks().idx(i as usize);
    PARKED.set(Some(0.0));
    unload_element();
    engine().set("trackLoaded", true);
    show_length();
    if track.f64_or("seconds", 0.0) == 0.0 {
        detach("Track not loaded:", wake()); // its metadata tell
    }
    enable_scrubbers(true);
    show_position(0.0, 0.0);
    sync_names();
    sync_icons();
    let ctx = engine::ensure()?;
    if mushra::active() {
        mushra::match_loudness();
    }
    if was_playing {
        if ctx.str("state") == "suspended" {
            let _ = ctx.ask("resume", &[]).await;
        }
        wake().await?;
        let _ = audio_el().ask("play", &[]).await;
        sync_icons();
    }
    Ok(())
}

pub fn choose(i: i32, keep_playing: bool) {
    detach("Track not selected:", select(i, keep_playing));
}

/// `saved`: id and length of tracks brought back from storage.
fn add(files: J, saved: J) {
    let audio = |f: &J| {
        let name = f.str("name").to_lowercase();
        f.str("type").starts_with("audio/") || [".flac", ".mp3", ".wav", ".ogg", ".m4a", ".aac", ".opus", ".webm"].iter().any(|e| name.ends_with(e))
    };
    let list: Vec<J> = files.iter().filter(|f| f.truthy() && audio(f)).collect();
    if list.is_empty() {
        return;
    }
    let first = tracks().len() as i32;
    for (i, file) in list.iter().enumerate() {
        let known = saved.idx(i);
        tracks().push(obj! {
            "name" => file.get("name"), "type" => file.get("type"),
            "file" => if file.bool("source") { NULL } else { file.clone() }, "source" => file.get("source"),
            "savedId" => known.get("id"), "seconds" => known.get("seconds"),
        });
    }
    if current_index() < 0 {
        choose(first, false);
    } else {
        sync_names();
    }
    if !saved.truthy() {
        let n = list.len();
        toast(&format!("Added {n} audio test track{} ({} total).", if n == 1 { "" } else { "s" }, tracks().len()), "success");
    }
}

fn remove(i: i32) {
    let active = current_index();
    let removed = if i >= 0 { tracks().call("splice", args![i, 1]).idx(0) } else { UNDEF };
    if removed.bool("url") {
        win().get("URL").call("revokeObjectURL", args![removed.get("url")]);
    }
    if removed.truthy() && i != active {
        if i < active {
            engine().set("activeTrackIdx", active - 1);
        }
        return sync_names();
    }
    let left = tracks().len() as i32;
    if left > 0 {
        choose(active.min(left - 1), false);
        return toast("Removed track; switched to next loaded test track.", "info");
    }
    audio_el().call("pause", &[]);
    PARKED.set(None);
    unload_element();
    let e = engine();
    e.set("activeTrackIdx", -1);
    e.set("objectUrl", NULL);
    e.set("trackLoaded", false);
    enable_scrubbers(false);
    show_position(0.0, 0.0);
    show_length();
    sync_names();
    sync_icons();
    super::graph::render();
    toast("Unloaded all audio tracks.", "info");
}

pub async fn play_pause() -> R<()> {
    if !engine().bool("trackLoaded") {
        toast("Upload an audio file (FLAC, MP3, WAV, etc.) to play.", "warn");
        return Ok(());
    }
    let ctx = engine::ensure()?;
    if ctx.str("state") == "suspended" {
        ctx.ask("resume", &[]).await?;
    }
    let el = audio_el();
    if el.bool("paused") {
        let start = async {
            wake().await?;
            el.ask("play", &[]).await
        };
        if let Err(e) = start.await {
            toast(&format!("Audio playback error: {}", message(&e)), "error");
        }
    } else {
        el.call("pause", &[]);
    }
    sync_icons();
    Ok(())
}

pub fn toggle_play() {
    detach("Playback:", play_pause());
}

fn bind_scrubber(name: &'static str) {
    let el = id(name);
    let share = move || (parse_float(&value_of(name)) / 1000.0).clamp(0.0, 1.0);
    let scrubbing = |on: bool| engine().set("isScrubbing", on);
    let sync_thumb = move |_| {
        let slot = if name == "mushraScrubber" { &SCRUB_MUSHRA } else { &SCRUB_MAIN };
        let step = slot.with_borrow(|(s, _)| *s);
        if step >= 0 {
            id(name).set("value", step.to_string());
        }
    };
    el.on("pointerenter", sync_thumb);
    el.on("focus", sync_thumb);
    el.on("pointerdown", move |_| scrubbing(true));
    el.on("input", move |_| if duration() > 0.0 { show_position(share(), duration()) });
    el.on("change", move |_| {
        if duration() > 0.0 {
            let share = share();
            seek(share * duration());
            show_position(share, duration());
        }
        scrubbing(false);
    });
    el.on("pointerup", move |_| scrubbing(false));
    el.on("pointercancel", move |_| scrubbing(false));
}

fn toggle_loop() {
    let el = audio_el();
    let on = !el.bool("loop");
    el.set("loop", on);
    for (name, size) in [("audioLoopBtn", "p-2"), ("mushraLoopBtn", "p-1.5")] {
        id(name).set("className", format!("lg-btn {size} shrink-0 {}", if on { "lg-btn-sky" } else { "text-slate-300" }));
    }
}

/// The effects on or off, without a click.
fn toggle_dsp() {
    let e = engine();
    let on = !e.bool("dspActive");
    e.set("dspActive", on);
    let (color, dot, label) = if on {
        ("lg-btn-emerald", "bg-emerald-300 shadow-[0_0_8px_rgba(110,231,183,0.9)]", "DSP on")
    } else {
        ("lg-btn-amber", "bg-amber-300", "DSP bypassed")
    };
    id("audioDspToggleBtn").set("className", format!("lg-btn {color} px-3.5 py-1.5 text-xs font-semibold flex items-center gap-1.5"));
    id("audioDspToggleDot").set("className", format!("w-2 h-2 rounded-full {dot}"));
    text_of("audioDspToggleLabel", label);
    engine::fade_dsp(on);
}

pub fn toggle_limiter() {
    let e = engine();
    let on = !e.bool("limiterEnabled");
    e.set("limiterEnabled", on);
    let button = id("audioLimiterBtn");
    button.set("textContent", if on { "Limiter on" } else { "Limiter off" });
    button.set("className", format!("lg-btn px-3 py-1.5 text-xs font-mono {}", if on { "lg-btn-emerald" } else { "text-slate-300" }));
    engine::wire_output();
}

fn sync_volume() {
    sync_volume_inner(true);
}

fn sync_volume_inner(notify_spatial: bool) {
    let e = engine();
    let (muted, db) = (e.bool("muted"), e.f64("outputGainDb"));
    text_of("audioOutputVolLabel", &if muted { "MUTE".into() } else { format!("{} dB", signed(db, 1)) });
    id("iconVolOn").class("hidden", muted);
    id("iconVolMute").class("hidden", !muted);
    let linear = if muted { 0.0 } else { db_gain(db) };
    // Applies to players only (analyzer tracks + Spatial + surround MC file), never live input.
    glide(&e.get("fileInputBus"), linear, 0.01);
    super::surround::sync_player_volume(linear);
    if notify_spatial {
        crate::spatial::sync_player_volume(db, muted);
    }
}

/// Move the highlight of a segmented control behind its active button.
pub fn segmented_thumb(container: &str, active: &J, tint: &str) {
    let thumb = id(container).find(".lg-seg-thumb");
    let width = active.f64("offsetWidth");
    if !thumb.some() || !(width > 0.0) {
        return;
    }
    thumb.call("setAttribute", args!["data-tint", tint]);
    let style = thumb.get("style");
    style.set("width", format!("{width}px"));
    style.set("transform", format!("translate3d({}px, 0, 0)", active.f64("offsetLeft")));
    style.set("opacity", "1");
}

pub fn all_segmented_thumbs() {
    let s = state();
    let anchor = match s.str("anchorMode").as_str() { "linked" => "btnNormLinked", "independent" => "btnNormIndep", _ => "btnRawSpl" };
    segmented_thumb("anchorModeSeg", &id(anchor), "emerald");
    let (tab, tint) = if s.str("activeWorkbenchTab") == "effetune" { ("tabEffeTuneWorkbench", "purple") } else { ("tabApoWorkbench", "amber") };
    segmented_thumb("workbenchTabSeg", &id(tab), tint);
    let (tool, tint) = if s.str("graphToolMode") == "eq" { ("toolModeEqBtn", "purple") } else { ("toolModePanBtn", "sky") };
    segmented_thumb("toolModeSeg", &id(tool), tint);
}

/// Whether typing goes into the focused element.
fn typing() -> bool {
    let el = doc().get("activeElement");
    matches!(el.str("tagName").as_str(), "INPUT" | "TEXTAREA" | "SELECT") || el.bool("isContentEditable")
}

/// Whether the focused element is a non-tab action button/link whose Space press
/// should click it rather than toggle universal playback.
fn on_action_control() -> bool {
    let el = doc().get("activeElement");
    if !el.some() {
        return false;
    }
    let tag = el.str("tagName");
    if tag == "SUMMARY" || tag == "A" {
        return true;
    }
    if tag == "BUTTON" {
        // Tab and drawer switchers shouldn't hijack Spacebar to re-click themselves.
        let is_tab = el.call("hasAttribute", args!["data-ui-tab-btn"]).truthy()
            || el.call("hasAttribute", args!["data-drawer"]).truthy();
        return !is_tab;
    }
    false
}

pub fn init() {
    for input in ["audioFileInput", "mushraAddTracksInput"] {
        files::file_input(input, |files| add(files, NULL));
    }
    for zone in ["audioPlayerSection", "mushraStudioSection"] {
        files::drop_zone(zone, |files| add(files, NULL));
    }
    for select in ["audioTrackSelect", "mushraTrackSelect"] {
        id(select).on("change", move |_| choose(value_of(select).parse().unwrap_or(-1), true));
    }
    id("playerSourceTracksBtn").on("click", |_| set_player_source("tracks"));
    id("playerSourceSpatialBtn").on("click", |_| set_player_source("spatial"));
    id("unloadAudioBtn").on("click", |_| remove(current_index()));
    id("audioPlayPauseBtn").on("click", |_| toggle_play());
    for button in ["audioRestartBtn", "mushraRestartBtn"] {
        id(button).on("click", |_| if engine().bool("trackLoaded") { seek(0.0) });
    }
    for button in ["audioLoopBtn", "mushraLoopBtn"] {
        id(button).on("click", |_| toggle_loop());
    }
    bind_scrubber("audioScrubber");
    bind_scrubber("mushraScrubber");
    id("audioDspToggleBtn").on("click", |_| toggle_dsp());
    id("audioLimiterBtn").on("click", |_| toggle_limiter());
    id("audioOutputVolSlider").on("input", |_| {
        engine().set("outputGainDb", parse_float(&value_of("audioOutputVolSlider")));
        engine().set("muted", false);
        sync_volume();
    });
    id("audioMuteBtn").on("click", |_| {
        engine().set("muted", !engine().bool("muted"));
        sync_volume();
    });
    id("audioClipLed").on("click", |_| {
        engine().set("clipped", false);
        id("audioClipLed").set("className", "lg-pill px-2.5 py-1 text-[10px] font-mono font-bold text-slate-400 shrink-0 transition");
    });

    let el = audio_el();
    el.on("loadedmetadata", |_| {
        show_length();
        let d = audio_el().f64("duration");
        if let Some(track) = current().filter(|t| d.is_finite() && t.f64("seconds") != d) {
            track.set("seconds", d);
            changed(); // saves it
        }
        park();
    });
    el.on("timeupdate", |_| {
        let el = audio_el();
        let d = el.f64("duration");
        if !engine().bool("isScrubbing") && d.is_finite() && d > 0.0 {
            show_position(el.f64("currentTime") / d, d);
        }
    });
    el.on("play", |_| {
        win().call("stopSpatial", &[]); // one player at a time
        if !tab_is("spatial") {
            set_player_source("tracks");
        }
        sync_icons();
        engine::wake_meters();
    });
    el.on("pause", |_| sync_icons());
    el.on("ended", |_| sync_icons());

    // Universal Spacebar play/pause: always controls the active source of the
    // shared player bar (never falls through to the analyzer track on Spatial).
    doc().on("keydown", |e| {
        if e.str("code") != "Space"
            || e.bool("metaKey")
            || e.bool("ctrlKey")
            || e.bool("altKey")
            || typing()
            || on_action_control()
        {
            return;
        }
        if player_source() == "spatial" || tab_is("spatial") {
            e.call("preventDefault", &[]);
            e.call("stopPropagation", &[]);
            crate::spatial::toggle_playback();
        } else if engine().bool("trackLoaded") {
            e.call("preventDefault", &[]);
            e.call("stopPropagation", &[]);
            toggle_play();
        }
    });

    win().on_passive("resize", |_| all_segmented_thumbs());
    after(50, all_segmented_thumbs);
    // Also when a popover opens or a font arrives.
    if let Ok(observer) = win().get("ResizeObserver").construct(args![function(|_| {
        all_segmented_thumbs();
        DONE
    })]) {
        for el in doc().all(".lg-segmented") {
            observer.call("observe", args![el]);
        }
    }

    expose_async("selectAudioTrack", |[i, keep, ..]| async move {
        select(i.num() as i32, keep.0 != false).await?;
        DONE
    });
    expose("addAudioTrackFiles", |[files, saved, ..]| {
        add(files, saved);
        DONE
    });
    expose("removeAudioTrack", |[i, ..]| {
        remove(i.num() as i32);
        DONE
    });
    expose_async("toggleAudioPlayPause", |_| async {
        play_pause().await?;
        DONE
    });
    expose("syncAllSegmentedThumbs", |_| {
        all_segmented_thumbs();
        DONE
    });
    expose("setPlayerBarSource", |[src, ..]| {
        set_player_source(&src.text());
        DONE
    });
    set_player_source("tracks");
    sync_volume_inner(false);
}
