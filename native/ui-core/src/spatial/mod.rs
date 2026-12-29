//! Spatial player: playlists, transport and the speaker space. Decoding and the
//! binaural fold run in a worker (`native/spatial`) that exists only while a
//! track is loaded; a small audio worklet plays its blocks into the EffeTune
//! chain, whose own BRIR stages are bypassed meanwhile (`__spatialPlaying`,
//! app/engine.rs).

mod model;
mod scene;

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, VecDeque};
use std::rc::Rc;

use js_sys::{Array, Float32Array, Object};
use wasm_bindgen::{prelude::*, JsCast};
use wasm_bindgen_futures::{spawn_local, JsFuture};
use web_sys::{Document, Element, HtmlElement, Window};

use briq_surround::layouts::Layout;

use crate::app::{ash_data, ash_synth, undo};
use crate::dom::{self, call_method, on_event, on_simple, reflect_get, reflect_set};
use model::{Library, RoomSet, Settings, Tags, SPEAKERS};
use scene::{Dot, Scene, View};

const LIBRARY_KEY: &str = "spatialLibraryV1";
const ROOM_KEY: &str = "spatialBrirV2";
/// Streams are 48 kHz in practice; the worker refuses a set at another rate.
const RATE: f64 = 48000.0;
/// A paused player gives its memory back after this long (or at once when the tab is hidden).
const IDLE_MS: i32 = 15_000;
const SAVE_MS: i32 = 400;
const FADE_MS: i32 = 40;
/// After the last change of the room settings; the BRIR of the analyzer comes first.
const FOLLOW_MS: i32 = 250;

#[derive(Clone, Copy, PartialEq, Debug)]
enum Phase {
    Stopped,
    Starting,
    Playing,
    Paused,
}

/// Audio of a track and its artwork; everything else is in the library.
#[derive(Clone)]
struct Audio {
    file: JsValue,
    stored: bool,
    art: Option<(JsValue, String)>,
}

/// What the decoder found out about the open track.
#[derive(Clone, Copy, Default)]
struct Stream {
    objects: f64,
    complexity: f64,
    latency: f64,
}

struct Run {
    key: String,
    node: JsValue,
    gain: JsValue,
    ctx: JsValue,
    /// The worker answered `opened`.
    opened: bool,
}

struct Spatial {
    window: Window,
    doc: Document,
    settings: RefCell<Settings>,
    library: RefCell<Library>,
    audio: RefCell<HashMap<String, Audio>>,
    /// The saved library is loaded with the first look at the player.
    restore: Cell<Restore>,
    phase: Cell<Phase>,
    /// Counts starts, stops and seeks away, so a slow start can tell it is late.
    session: Cell<u32>,
    worker: RefCell<Option<JsValue>>,
    run: RefCell<Option<Run>>,
    stream: Cell<Stream>,
    position: Cell<f64>,
    duration: Cell<f64>,
    /// The seek bar is being dragged.
    seeking: Cell<bool>,
    /// Moments of the block being heard: when to show them (page clock, ms).
    moments: RefCell<VecDeque<(f64, Vec<f32>)>>,
    scene: RefCell<Option<Scene>>,
    selected: Cell<usize>,
    visible: Cell<bool>,
    shown_objects: Cell<Option<usize>>,
    underruns: Cell<u32>,
    generating: Cell<bool>,
    /// Key of the set read last.
    set_used: RefCell<String>,
    /// One set at a time.
    making: futures_util::lock::Mutex<()>,
    timers: [Cell<i32>; 5],
    /// `loaded_ms` at the last set, and how long that took to render.
    fetched: Cell<f64>,
    /// The bar shows a download that the next set waited for.
    downloaded: Cell<bool>,
    render_ms: Cell<f64>,
    /// Being recorded.
    tape: RefCell<Option<Recorded>>,
}

/// A recording of the player; the worker stays until it ends.
struct Recorded {
    /// For the worker, once there is one.
    port: Option<JsValue>,
    rate: f64,
}

#[derive(Clone, Copy, PartialEq)]
enum Restore {
    Waiting,
    Running,
    Done,
}

/// Slots of `timers`.
const IDLE: usize = 0;
const SAVE: usize = 1;
const FADE: usize = 2;
const FOLLOW: usize = 3;
const BAR: usize = 4;

thread_local!(static PLAYER: RefCell<Option<Rc<Spatial>>> = const { RefCell::new(None) });

fn text(e: &JsValue) -> String {
    let message = dom::str_prop(e, "message");
    if message.is_empty() { e.as_string().unwrap_or_else(|| "unknown error".into()) } else { message }
}

fn number(o: &JsValue, key: &str) -> f64 {
    reflect_get(o, key).as_f64().unwrap_or(0.0)
}

fn object(fields: &[(&str, JsValue)]) -> JsValue {
    let o = Object::new();
    for (key, value) in fields {
        reflect_set(&o, key, value);
    }
    o.into()
}

fn numbers(values: &[f64]) -> JsValue {
    values.iter().map(|v| JsValue::from_f64(*v)).collect::<Array>().into()
}

/// Pairs of a set generated for `src`, reordered for `dst` by universe slot
/// (an LFE takes the centre pair). `None` when `src` lacks a slot `dst`
/// needs. Sets stay in JS arrays: up to 27 MB that this module's memory, which
/// never shrinks, would keep for good.
fn remap_set(data: &Float32Array, src: &'static Layout, dst: &'static Layout) -> Option<Float32Array> {
    let taps = data.length() / (src.channels.len() * 2) as u32;
    if taps == 0 || data.length() != src.channels.len() as u32 * 2 * taps {
        return None;
    }
    if src.code == dst.code {
        return Some(data.clone());
    }
    let out = Float32Array::new_with_length(dst.channels.len() as u32 * 2 * taps);
    for (to, &u) in dst.channels.iter().enumerate() {
        let slot = u as usize;
        let want = if briq_surround::layouts::is_lfe(slot) {
            briq_surround::layouts::CENTRE
        } else {
            slot
        };
        let at = src.channels.iter().position(|&s| s as usize == want)? as u32;
        out.set(&data.subarray(at * 2 * taps, (at + 1) * 2 * taps), to as u32 * 2 * taps);
    }
    Some(out)
}

/// Names of the layout's speakers without sound in `set`.
fn silent_in(set: &Float32Array, channels: &[u8]) -> Vec<&'static str> {
    let pair = set.length() / channels.len().max(1) as u32;
    let mut part = vec![0.0f32; 4096];
    model::silent_speakers(channels, |channel| {
        let (mut at, end) = (channel as u32 * pair, (channel as u32 + 1) * pair);
        while at < end {
            let n = (end - at).min(part.len() as u32);
            let part = &mut part[..n as usize];
            set.subarray(at, at + n).copy_to(part);
            let energy: f64 = part.iter().map(|&v| f64::from(v) * f64::from(v)).sum();
            // Enough to know that it sounds.
            if energy > 1e-20 {
                return energy;
            }
            at += n;
        }
        0.0
    })
}

impl Spatial {
    fn el(&self, id: &str) -> Option<Element> {
        self.doc.get_element_by_id(id)
    }

    fn js(&self) -> JsValue {
        dom::window_js(&self.window)
    }

    fn call(&self, name: &str, args: &[JsValue]) -> JsValue {
        call_method(&self.js(), name, args).unwrap_or(JsValue::UNDEFINED)
    }

    /// Call a function of the page's scripts and wait for its promise.
    async fn wait(&self, name: &str, args: &[JsValue]) -> Result<JsValue, JsValue> {
        settle(self.call(name, args)).await
    }

    fn bridge(&self, name: &str, args: &[JsValue]) -> JsValue {
        call_method(&reflect_get(&self.js(), "__peqBridge"), name, args).unwrap_or(JsValue::UNDEFINED)
    }

    fn set_text(&self, id: &str, value: &str) {
        if let Some(el) = self.el(id) {
            if el.text_content().as_deref() != Some(value) {
                dom::set_text_in_place(&el, value);
            }
        }
    }

    fn set_class(&self, id: &str, class: &str, on: bool) {
        if let Some(el) = self.el(id) {
            let _ = el.class_list().toggle_with_force(class, on);
        }
    }

    fn set_value(&self, id: &str, value: &str) {
        let Some(el) = self.el(id) else { return };
        let focused = self.doc.active_element().is_some_and(|a| a == el);
        if dom::str_prop(&el, "value") != value && !(focused && el.tag_name() == "INPUT") {
            reflect_set(&el, "value", &value.into());
        }
    }

    fn set_disabled(&self, id: &str, on: bool) {
        if let Some(el) = self.el(id) {
            reflect_set(&el, "disabled", &on.into());
        }
    }

    fn pressed(&self, id: &str, on: bool) {
        if let Some(el) = self.el(id) {
            let _ = el.set_attribute("aria-pressed", if on { "true" } else { "false" });
        }
        self.set_class(id, "lg-btn-sky", on);
    }

    fn value(&self, id: &str) -> String {
        self.el(id).map(|el| dom::str_prop(&el, "value")).unwrap_or_default()
    }

    fn status(&self, message: &str) {
        self.set_text("spatialStatusLine", message);
    }

    fn toast(&self, message: &str, kind: &str) {
        self.call("showToast", &[message.into(), kind.into()]);
    }

    fn timer(self: &Rc<Self>, slot: usize, ms: i32, then: impl FnOnce(&Rc<Self>) + 'static) {
        self.window.clear_timeout_with_handle(self.timers[slot].get());
        let a = self.clone();
        let run = Closure::once_into_js(move || then(&a));
        let id = self.window.set_timeout_with_callback_and_timeout_and_arguments_0(run.unchecked_ref(), ms);
        self.timers[slot].set(id.unwrap_or(0));
    }

    fn cancel(&self, slot: usize) {
        self.window.clear_timeout_with_handle(self.timers[slot].replace(0));
    }

    fn asset(&self, path: &str) -> String {
        let version = self.bridge("getAssetVersion", &[]).as_string().unwrap_or_default();
        let base = self.doc.base_uri().ok().flatten().unwrap_or_default();
        web_sys::Url::new_with_base(&format!("{path}?v={version}"), &base).map(|u| u.href()).unwrap_or_default()
    }

    fn playing(&self) -> bool {
        matches!(self.phase.get(), Phase::Playing | Phase::Starting)
    }

    fn current(&self) -> Option<(String, Tags)> {
        let library = self.library.borrow();
        let key = library.current_key.clone()?;
        let tags = library.tracks.get(&key)?.clone();
        Some((key, tags))
    }

    fn loaded(&self) -> bool {
        self.phase.get() != Phase::Stopped
    }
}

async fn settle(value: JsValue) -> Result<JsValue, JsValue> {
    match value.dyn_into::<js_sys::Promise>() {
        Ok(promise) => JsFuture::from(promise).await,
        Err(value) => Ok(value),
    }
}

// Settings ---------------------------------------------------------------

impl Spatial {
    /// An uploaded room by its file's name.
    fn room(&self) -> String {
        ash_data::room_label()
    }

    /// The generated set belongs to the selected room.
    fn room_set(&self) -> Option<RoomSet> {
        let room = self.room();
        self.settings.borrow().brir_set_meta.clone().filter(|m| m.space_id == room)
    }

    fn edit(self: &Rc<Self>, change: impl FnOnce(&mut Settings)) {
        let mut next = self.settings.borrow().clone();
        change(&mut next);
        if let Some(value) = serde_json::to_string(&next).ok().and_then(|s| js_sys::JSON::parse(&s).ok()) {
            self.bridge("setStateValue", &["spatial".into(), value]);
        }
        self.call("__undoBump", &[]);
        self.apply(next);
    }

    /// Take over what undo or a reload put into `state.spatial`.
    fn sync(self: &Rc<Self>) {
        let value = self.bridge("getStateValue", &["spatial".into()]);
        let json = js_sys::JSON::stringify(&value).ok().and_then(|s| s.as_string());
        let mut next = Settings::parse(json.as_deref());
        // The store has only the latest set: an undo step must not bring back another's name.
        let latest = self.settings.borrow().brir_set_meta.clone();
        if latest.is_some() && latest != next.brir_set_meta && undo::paused() && !undo::restoring() {
            next.brir_set_meta = latest;
            return self.edit(|s| *s = next);
        }
        self.apply(next);
    }

    fn apply(self: &Rc<Self>, next: Settings) {
        let before = self.settings.replace(next);
        let (same_layout, same_decoder, same_gains, same_room, vol_changed, vol_db) = {
            let now = self.settings.borrow();
            (
                now.layout == before.layout,
                now.decoder() == before.decoder(),
                now.gains() == before.gains(),
                now.brir_set_meta == before.brir_set_meta,
                (now.volume_db - before.volume_db).abs() > 1e-9,
                now.volume_db,
            )
        };
        if vol_changed {
            crate::app::controls::set_player_volume(vol_db, true);
        }
        self.set_volume();
        self.render_settings();
        self.render_transport();
        if !same_layout {
            self.follow();
        }
        if !same_decoder && self.loaded() {
            // The decoder takes these when it is made.
            let playing = self.playing();
            self.release();
            if playing {
                self.start();
            }
            return;
        }
        if !same_gains {
            let gains = numbers(&self.settings.borrow().gains());
            self.post(&[("cmd", "gains".into()), ("gains", gains)]);
        }
        if !same_room && self.settings.borrow().brir_set_meta.is_some() {
            self.swap_set();
        }
    }

    fn preamp(&self) -> f64 {
        model::gain(self.settings.borrow().preamp_db)
    }

    fn set_volume(&self) {
        let (_, muted) = crate::app::controls::player_volume();
        let level = if muted {
            0.0
        } else {
            let s = self.settings.borrow();
            model::gain(s.volume_db + s.preamp_db)
        };
        if let Some(run) = self.run.borrow().as_ref() {
            let now = number(&run.ctx, "currentTime");
            call_method(&reflect_get(&run.gain, "gain"), "setTargetAtTime", &[level.into(), now.into(), 0.03.into()]);
        }
        if self.tape.borrow().is_some() {
            self.post(&[("cmd", "tape".into()), ("gain", self.preamp().into())]);
        }
    }

    fn render_settings(&self) {
        let s = self.settings.borrow();
        let fed = model::layout(&s.layout).1;
        // A speaker the chosen layout does not feed is not shown or picked.
        if !fed.contains(&(self.selected.get() as u8)) {
            self.selected.set(fed.first().copied().unwrap_or(0) as usize);
        }
        for (id, value) in [
            ("spatialLayoutSelect", s.layout.clone()),
            ("spatialPreampInput", s.preamp_db.to_string()),
            ("spatialDialnormSelect", s.dialnorm_mode.to_string()),
            ("spatialDrcSelect", s.drc_mode.clone()),
            ("spatialDrcBoostInput", s.drc_boost.to_string()),
            ("spatialDrcCutInput", s.drc_cut.to_string()),
            ("spatialValidationSelect", s.validation_profile.clone()),
            ("spatialOamdTrimSelect", s.oamd_trim.to_string()),
            ("spatialSelGain", s.channel(self.selected.get()).gain_db.to_string()),
        ] {
            self.set_value(id, &value);
        }
        // Set even while dragged with the keyboard shortcuts.
        if let Some(el) = self.el("spatialVolumeRange") {
            reflect_set(&el, "value", &s.volume_db.to_string().into());
        }
        self.set_text("spatialVolumeVal", &format!("{:.1} dB", s.volume_db));
        self.set_class("spatialDrcCustomRow", "hidden", s.drc_mode != "custom");
        self.set_class("spatialClearSoloBtn", "hidden", !s.any_solo());
        self.set_text("spatialSelSpk", SPEAKERS[self.selected.get()]);
        self.pressed("spatialObjectsBtn", s.show_objects);
        for (slot, name) in SPEAKERS.iter().enumerate() {
            let channel = s.channel(slot);
            let shown = fed.contains(&(slot as u8));
            let dim = if s.audible(slot) { "1" } else { "0.5" };
            // Its name in the room and its row in Details; speakers the
            // chosen layout does not feed are not displayed at all.
            for el in ["Spk", "Lvl"].into_iter().filter_map(|kind| self.el(&format!("spatial{kind}-{name}"))) {
                let style = el.unchecked_ref::<HtmlElement>().style();
                let _ = style.set_property("display", if shown { "" } else { "none" });
                let _ = style.set_property("opacity", dim);
                let _ = el.class_list().toggle_with_force("selected", slot == self.selected.get());
                for (kind, on, class) in [("solo", channel.solo, "lg-btn-sky"), ("mute", channel.muted, "lg-btn-rose")] {
                    if let Ok(Some(button)) = el.query_selector(&format!("[data-spatial=\"{kind}\"]")) {
                        let _ = button.set_attribute("aria-pressed", if on { "true" } else { "false" });
                        let _ = button.class_list().toggle_with_force(class, on);
                    }
                }
            }
        }
        if let Some(scene) = self.scene.borrow_mut().as_mut() {
            scene.set_speakers(
                std::array::from_fn(|i| fed.contains(&(i as u8))),
                std::array::from_fn(|i| s.audible(i)),
                self.selected.get(),
            );
            scene.draw();
        }
        drop(s);
        self.render_room();
    }

    fn render_room(&self) {
        let room = self.room();
        let name = if room.is_empty() { "?" } else { &room };
        let meta = self.settings.borrow().brir_set_meta.clone();
        self.set_text("spatialBrirMeta", &match (self.room_set(), meta) {
            (Some(m), _) => {
                format!("{} · {} · {:.0} taps at {:.1} kHz", m.space_id, m.listener_name, m.taps, m.fs / 1000.0)
            }
            (None, Some(m)) => format!("The last set is for {}. The one for {name} is generated before it plays.", m.space_id),
            (None, None) => "Generated before the first track plays.".into(),
        });
        if !self.generating.get() {
            self.set_text("spatialGenerateBtn", &format!("Generate for {name}"));
        }
        self.set_value("spatialRoomSelect", &self.value("ashSpaceSelect"));
        let spaces = Array::from(&reflect_get(&self.bridge("getAshState", &[]), "spaces"));
        let space = spaces.iter().find(|s| dom::str_prop(s, "id") == room);
        self.set_text("spatialRoomInfo", &space.map_or(String::new(), |s| format!("RT60 {:.2} s", number(&s, "rt60"))));
    }

    /// The same rooms as the Room drawer, of every category.
    fn fill_rooms(&self) {
        let Some(select) = self.el("spatialRoomSelect") else { return };
        let spaces = Array::from(&reflect_get(&self.bridge("getAshState", &[]), "spaces"));
        if number(&select, "length") as u32 != spaces.length() {
            select.set_text_content(None);
            for space in spaces.iter() {
                let Ok(option) = self.doc.create_element("option") else { return };
                let (id, name) = (dom::str_prop(&space, "id"), dom::str_prop(&space, "name"));
                let _ = option.set_attribute("value", &id);
                option.set_text_content(Some(&format!("{id} — {}", name.strip_suffix(&id).unwrap_or(&name).trim_end_matches([' ', '-']))));
                let _ = select.append_child(&option);
            }
        }
        self.render_room();
    }

    /// The Room drawer's select is the one that counts; set it like a user would.
    fn pick_room(&self, id: &str) {
        let change = |el: &Element| {
            let init = web_sys::EventInit::new();
            init.set_bubbles(true);
            if let Ok(event) = web_sys::Event::new_with_event_init_dict("change", &init) {
                let _ = el.dispatch_event(&event);
            }
        };
        let Some(select) = self.el("ashSpaceSelect") else { return };
        reflect_set(&select, "value", &id.into());
        if dom::str_prop(&select, "value") != id {
            if let Some(category) = self.el("ashSpaceCategorySelect") {
                reflect_set(&category, "value", &"all".into());
                change(&category);
            }
            reflect_set(&select, "value", &id.into());
        }
        change(&select);
    }
}

// Speaker sets -----------------------------------------------------------

impl Spatial {
    fn layout(&self) -> Result<&'static Layout, JsValue> {
        let name = self.settings.borrow().layout.clone();
        briq_surround::layouts::by_name(&name).or_else(|| briq_surround::layouts::by_name("7.1.4")).ok_or("Unknown speaker layout.".into())
    }

    /// The set in the store, if it is for the room, the listener and the settings chosen
    /// (`wanted`) and has all speakers of the layout.
    fn usable(&self, wanted: &str, layout: &'static Layout) -> Option<RoomSet> {
        let meta = self.settings.borrow().brir_set_meta.clone()?;
        // Sets of older versions only know their room.
        let same = if meta.made_for.is_empty() { meta.space_id == self.room() } else { meta.made_for == wanted };
        let covers = briq_surround::layouts::by_name(&meta.layout).filter(|l| l.name == meta.layout).is_some_and(|src| model::covers(src, layout));
        (same && covers).then_some(meta)
    }

    /// The set for what is chosen now, generated if there is none, or in any case with
    /// `anew`. There is no sound without one: a failure is an error.
    async fn ensure_set(self: &Rc<Self>, mut anew: bool) -> Result<RoomSet, JsValue> {
        let _one = self.making.lock().await;
        // Another choice meanwhile needs another set.
        for _ in 0..8 {
            let (wanted, layout) = (ash_synth::room_key().await, self.layout()?);
            if let Some(meta) = self.usable(&wanted, layout).filter(|_| !anew) {
                return Ok(meta);
            }
            self.generating.set(true);
            self.cancel(BAR);
            self.set_disabled("spatialGenerateBtn", true);
            self.set_class("spatialGenProgressWrap", "hidden", false);
            ash_synth::fill_up("spatialGenProgressBar", false);
            if !self.downloaded.get() {
                self.progress(0.0, "Starting…");
            }
            if self.phase.get() == Phase::Starting {
                self.status(&format!("Generating the speakers in {}…", self.room()));
            }
            let started = self.now();
            let made = self.synthesize(&wanted, layout).await;
            self.generating.set(false);
            self.set_class("spatialGenProgressWrap", "hidden", made.is_err());
            self.set_disabled("spatialGenerateBtn", false);
            self.render_room();
            let made = made?;
            let loaded = ash_data::loaded_ms();
            self.progress(1.0, &format!("Speakers ready · {} · {}", made.space_id, made.layout));
            self.set_text("spatialGenProgressPct", &ash_data::times(loaded - self.fetched.replace(loaded), self.render_ms.get()));
            // Too fast for its progress to be seen
            ash_synth::fill_up("spatialGenProgressBar", !self.downloaded.replace(false) && self.now() - started < 400.0);
            self.hide_bar(ash_synth::RESULT_MS as i32);
            self.keep_set(Some(made));
            anew = false;
        }
        Err("The room settings keep changing.".into())
    }

    /// The store has one set, so this is no undo step.
    fn keep_set(self: &Rc<Self>, meta: Option<RoomSet>) {
        undo::without_step(|| self.edit(|s| s.brir_set_meta = meta));
    }

    /// Impulse responses for the fold, left and right ear of every channel
    /// of the current layout, in decoder order.
    async fn speaker_set(self: &Rc<Self>) -> Result<JsValue, JsValue> {
        let mut anew = false;
        for _ in 0..3 {
            let meta = self.ensure_set(anew).await?;
            let layout = self.layout()?;
            let saved = self.wait("persistIdbGet", &["kv".into(), ROOM_KEY.into()]).await?;
            // The browser may have cleared its store.
            anew = dom::str_prop(&saved, "key") != meta.key;
            if anew {
                continue;
            }
            let data = Float32Array::new(&reflect_get(&saved, "data"));
            let pairs = briq_surround::layouts::by_name(&meta.layout).and_then(|src| remap_set(&data, src, layout));
            match pairs.filter(|p| silent_in(p, layout.channels).is_empty()) {
                Some(pairs) => {
                    self.set_used.replace(meta.key);
                    return self.resampled(&pairs, number(&saved, "fs"), layout.channels.len()).await;
                }
                None => anew = true,
            }
        }
        Err("The room set could not be kept in the browser's storage.".into())
    }

    async fn resampled(&self, set: &Float32Array, from: f64, count: usize) -> Result<JsValue, JsValue> {
        if from == RATE {
            return Ok(set.clone().into());
        }
        self.wait("initAshMainCore", &[]).await?;
        let paths = 2 * count;
        let taps = set.length() / paths as u32;
        let out: Vec<Float32Array> = (0..paths as u32)
            .map(|i| self.call("resampleExactMainWasm", &[set.subarray(i * taps, (i + 1) * taps).into(), from.into(), RATE.into()]))
            .filter_map(|r| r.dyn_into().ok())
            .collect();
        let Some(first) = out.first().filter(|_| out.len() == paths) else {
            return Err("The speaker set could not be resampled.".into());
        };
        let all = Float32Array::new_with_length(first.length() * paths as u32);
        out.iter().enumerate().for_each(|(i, r)| all.set(r, i as u32 * first.length()));
        Ok(all.into())
    }

    /// Another room while a track is open: the worker crossfades to it.
    fn swap_set(self: &Rc<Self>) {
        // One that is starting takes the latest set itself.
        if !self.loaded() || self.run.borrow().is_none() {
            return;
        }
        let (a, session) = (self.clone(), self.session.get());
        spawn_local(async move {
            let set = a.speaker_set().await;
            if session != a.session.get() {
                return;
            }
            match set {
                Ok(irs) => {
                    let buffer = reflect_get(&irs, "buffer");
                    let message = object(&[("cmd", "irs".into()), ("irs", irs), ("irRate", RATE.into())]);
                    if let Some(worker) = a.worker.borrow().as_ref() {
                        call_method(worker, "postMessage", &[message, Array::of1(&buffer).into()]);
                    }
                    a.describe();
                }
                Err(e) => a.fail(&text(&e)),
            }
        });
    }

    fn progress(&self, share: f64, label: &str) {
        let percent = format!("{:.0}%", share.clamp(0.0, 1.0) * 100.0);
        if let Some(bar) = self.el("spatialGenProgressBar") {
            let _ = bar.unchecked_ref::<HtmlElement>().style().set_property("width", &percent);
        }
        self.set_text("spatialGenProgressPct", &percent);
        if !label.is_empty() {
            self.set_text("spatialGenProgressLabel", label);
        }
    }

    async fn generate(self: Rc<Self>) {
        // The bar next to the button shows that it is ready.
        if let Err(e) = self.ensure_set(true).await {
            self.toast(&format!("Room set failed: {}", text(&e)), "error");
        }
    }

    /// Later, unless a generation has it then.
    fn hide_bar(self: &Rc<Self>, ms: i32) {
        self.timer(BAR, ms, |a| if !a.generating.get() {
            a.set_class("spatialGenProgressWrap", "hidden", true);
        });
    }

    /// Something in the Room panel or the layout changed: the set follows at once if the
    /// player is in use, else before it plays. What plays goes on with the last set until then.
    fn follow(self: &Rc<Self>) {
        self.render_room();
        if undo::restoring() || !self.loaded() && !self.visible.get() {
            return;
        }
        self.timer(FOLLOW, FOLLOW_MS, |a| {
            let a = a.clone();
            spawn_local(async move {
                if let Err(e) = a.ensure_set(false).await {
                    a.toast(&format!("Room set failed: {}", text(&e)), "error");
                }
            });
        });
    }

    async fn synthesize(self: &Rc<Self>, wanted: &str, layout: &'static Layout) -> Result<RoomSet, JsValue> {
        let space_id = self.room();
        let ids = layout.full_range();
        let directions: Array = ids
            .iter()
            .map(|s| model::synth_direction(*s))
            .map(|(az, el)| object(&[("azimDeg", az.into()), ("elevDeg", el.into())]))
            .collect();
        let a = self.clone();
        // Storing the set is the last step.
        let on_progress = Closure::<dyn FnMut(JsValue, JsValue)>::new(move |share: JsValue, label: JsValue| {
            let label = label.as_string().unwrap_or_default();
            if a.downloaded.get() {
                a.set_text("spatialGenProgressLabel", &label); // it never goes back
            } else {
                a.progress(share.as_f64().unwrap_or(0.0) * 0.92, &label);
            }
        });
        let args = [directions.into(), numbers(&vec![0.0; ids.len()]), RATE.into(), on_progress.as_ref().clone(), true.into()];
        let capture = self.wait("captureSpeakerPairs", &args).await?;
        self.render_ms.set(number(&capture, "renderMs"));
        let pairs = Array::from(&reflect_get(&capture, "pairs"));
        let mut paths = Vec::new();
        for &u in layout.channels {
            // A subwoofer shares the centre's response.
            let slot = if briq_surround::layouts::is_lfe(u as usize) {
                briq_surround::layouts::CENTRE
            } else {
                u as usize
            };
            let from = ids.iter().position(|s| *s == slot).unwrap_or(0);
            let pair = Array::from(&pairs.get(from as u32));
            paths.extend([Float32Array::new(&pair.get(0)), Float32Array::new(&pair.get(1))]);
        }
        let taps = paths.iter().map(Float32Array::length).min().unwrap_or(0);
        if taps < 16 {
            return Err("the synthesis returned no responses".into());
        }
        let all = Float32Array::new_with_length(paths.len() as u32 * taps);
        paths.iter().enumerate().for_each(|(i, p)| all.set(&p.subarray(0, taps), i as u32 * taps));
        // A direction outside the post grid exports as silence; never store
        // a set the fold would have to refuse.
        let silent = silent_in(&all, layout.channels);
        if !silent.is_empty() {
            return Err(format!(
                "the synthesis returned no sound for {}.",
                silent.join(", ")
            )
            .into());
        }
        let listener = reflect_get(&self.bridge("getAshState", &[]), "loadedListenerSofa");
        let meta = RoomSet {
            key: format!("{space_id}|{}|{:.0}", layout.name, js_sys::Date::now()),
            fs: number(&capture, "fs"),
            taps: f64::from(taps),
            listener_name: dom::str_prop(&listener, "name"),
            space_id,
            layout: layout.name.to_string(),
            made_for: wanted.to_string(),
        };
        let record = object(&[("key", meta.key.as_str().into()), ("fs", meta.fs.into()), ("taps", meta.taps.into()), ("data", all.buffer().into())]);
        self.wait("persistIdbPut", &["kv".into(), ROOM_KEY.into(), record]).await?;
        Ok(meta)
    }
}

// Transport --------------------------------------------------------------

impl Spatial {
    fn post(&self, fields: &[(&str, JsValue)]) {
        if let Some(worker) = self.worker.borrow().as_ref() {
            call_method(worker, "postMessage", &[object(fields)]);
        }
    }

    fn node(&self, fields: &[(&str, JsValue)]) {
        if let Some(run) = self.run.borrow().as_ref() {
            call_method(&reflect_get(&run.node, "port"), "postMessage", &[object(fields)]);
        }
    }

    fn new_worker(self: &Rc<Self>, on_message: impl Fn(&Rc<Self>, &JsValue, JsValue) + 'static) -> Result<JsValue, JsValue> {
        let class: js_sys::Function = reflect_get(&self.js(), "Worker").dyn_into()?;
        let worker = js_sys::Reflect::construct(&class, &Array::of2(&self.asset("js/worker.js").into(), &object(&[("name", "spatial".into())])))?;
        let (a, w) = (self.clone(), worker.clone());
        let on = Closure::<dyn FnMut(JsValue)>::new(move |e: JsValue| {
            let data = reflect_get(&e, "data");
            // An error event has a message instead of data.
            on_message(&a, &w, if data.is_object() { data } else { object(&[("error", text(&e).into())]) });
        })
        .into_js_value();
        reflect_set(&worker, "onmessage", &on);
        reflect_set(&worker, "onerror", &on);
        Ok(worker)
    }

    fn heard(self: &Rc<Self>, message: &JsValue) {
        if let Ok(frames) = reflect_get(message, "frames").dyn_into::<Float32Array>() {
            return self.receive(&frames.to_vec());
        }
        let has = |key: &str| !reflect_get(message, key).is_undefined();
        if has("error") {
            self.fail(&dom::str_prop(message, "error"));
        } else if has("ended") {
            self.ended();
        } else if has("taped") {
            self.taped();
        } else if has("stats") {
            self.render_stats(&reflect_get(message, "stats"));
        } else if has("opened") {
            if let Some(run) = self.run.borrow_mut().as_mut() {
                run.opened = true;
            }
            self.duration.set(number(message, "seconds"));
            self.stream.set(Stream {
                objects: number(message, "objects"),
                complexity: number(message, "complexity"),
                latency: number(message, "latency"),
            });
            self.render_now();
            self.render_transport();
        }
    }

    fn fail(self: &Rc<Self>, error: &str) {
        self.stop();
        self.status(error);
        self.toast(&format!("Spatial: {error}"), "error");
    }

    fn start(self: &Rc<Self>) {
        crate::app::controls::set_player_source("spatial");
        let session = self.session.get() + 1;
        self.session.set(session);
        self.cancel(IDLE);
        self.phase.set(Phase::Starting);
        self.status("Loading…");
        self.render_transport();
        let a = self.clone();
        spawn_local(async move {
            if let Err(e) = a.launch(session).await {
                if session == a.session.get() {
                    a.fail(&text(&e));
                }
            }
        });
    }

    async fn launch(self: &Rc<Self>, session: u32) -> Result<(), JsValue> {
        let Some((key, _)) = self.current() else { return Err("No track selected.".into()) };
        // Before the first wait, so the click still counts.
        let ctx = self.call("ensureAudioContextInitialized", &[]);
        self.call("resumeAutoSuspendedContext", &[]);
        if dom::str_prop(&ctx, "state") != "running" {
            settle(call_method(&ctx, "resume", &[]).unwrap_or(JsValue::UNDEFINED)).await?;
        }
        call_method(&self.bridge("getAudioEl", &[]), "pause", &[]);
        self.call("stopUpmix71McTransport", &[]);
        let irs = self.speaker_set().await?;
        crate::app::add_worklet(&crate::js::J(ctx.clone())).await?;
        if session != self.session.get() {
            return Ok(());
        }
        self.drop_run();
        self.underruns.set(0);
        self.stream.set(Stream::default());
        if self.worker.borrow().is_none() {
            let worker = self.new_worker(|a, w, message| {
                // Not from a worker that was let go.
                if a.worker.borrow().as_ref() == Some(w) {
                    a.heard(&message);
                }
            })?;
            self.worker.replace(Some(worker));
            self.send_tape();
        }
        let class: js_sys::Function = reflect_get(&self.js(), "AudioWorkletNode").dyn_into()?;
        let options = object(&[("numberOfInputs", 0.into()), ("outputChannelCount", numbers(&[2.0]))]);
        let node = js_sys::Reflect::construct(&class, &Array::of3(&ctx, &"spatial-out".into(), &options))?;
        let a = self.clone();
        let on_empty = Closure::<dyn FnMut()>::new(move || {
            // The queue also runs dry at the end of a track.
            if a.phase.get() == Phase::Playing && a.position.get() + 0.3 < a.duration.get() {
                a.underruns.set(a.underruns.get() + 1);
            }
        });
        reflect_set(&reflect_get(&node, "port"), "onmessage", &on_empty.into_js_value());
        let gain = call_method(&ctx, "createGain", &[]).ok_or("No audio context.")?;
        call_method(&node, "connect", &[gain.clone()]);
        let channel = web_sys::MessageChannel::new()?;
        call_method(&reflect_get(&node, "port"), "postMessage", &[object(&[("port", channel.port1().into())]), Array::of1(&channel.port1()).into()]);

        let file = self.audio.borrow().get(&key).map(|t| t.file.clone()).ok_or("The track's audio is missing.")?;
        let (config, gains) = {
            let s = self.settings.borrow();
            (numbers(&s.decoder()), numbers(&s.gains()))
        };
        // Handed over with the port, not copied.
        let set = reflect_get(&irs, "buffer");
        let message = object(&[
            ("cmd", "open".into()),
            ("file", file),
            ("config", config),
            ("gains", gains),
            ("irs", irs),
            ("irRate", RATE.into()),
            ("rate", reflect_get(&ctx, "sampleRate")),
            ("at", self.position.get().into()),
            ("visible", self.visible.get().into()),
            ("decoder", self.asset("vendor/openjoc/openjoc.wasm").into()),
            ("port", channel.port2().into()),
        ]);
        let worker = self.worker.borrow().clone().unwrap_or(JsValue::NULL);
        call_method(&worker, "postMessage", &[message, Array::of2(&channel.port2(), &set).into()]);
        self.run.replace(Some(Run { key, node, gain, ctx, opened: false }));
        // Replaced since it was read?
        if self.settings.borrow().brir_set_meta.as_ref().is_some_and(|m| m.key != *self.set_used.borrow()) {
            self.swap_set();
        }
        self.enter(session).await;
        Ok(())
    }

    /// Switch the chain to Spatial and let the sound in.
    async fn enter(self: &Rc<Self>, session: u32) {
        self.cancel(FADE);
        reflect_set(&self.js(), "__spatialPlaying", &true.into());
        let _ = self.wait("syncBinauralChain", &[]).await;
        if session != self.session.get() {
            return;
        }
        {
            let run = self.run.borrow();
            let Some(run) = run.as_ref() else { return };
            // Back from silence: at the right level from the first sample (honouring shared player mute).
            let (_, muted) = crate::app::controls::player_volume();
            let s = self.settings.borrow();
            let level = if muted { 0.0 } else { model::gain(s.volume_db + s.preamp_db) };
            reflect_set(&reflect_get(&run.gain, "gain"), "value", &level.into());
            call_method(&run.gain, "connect", &[reflect_get(&self.bridge("getAudioEngine", &[]), "binauralBus")]);
        }
        self.node(&[("play", true.into())]);
        self.phase.set(Phase::Playing);
        self.call("wakeAudioMeterLoop", &[]);
        self.describe();
        self.render_transport();
        self.media_session();
    }

    /// Fade out, then hand the chain back.
    fn leave(self: &Rc<Self>) {
        self.node(&[("play", false.into())]);
        self.timer(FADE, FADE_MS, |a| {
            if a.phase.get() == Phase::Stopped {
                a.drop_run();
                a.drop_worker();
            } else if let Some(run) = a.run.borrow().as_ref() {
                call_method(&run.gain, "disconnect", &[]);
            }
            a.hand_back();
        });
    }

    fn hand_back(&self) {
        if dom::bool_prop(&self.js(), "__spatialPlaying") {
            reflect_set(&self.js(), "__spatialPlaying", &false.into());
            self.call("syncBinauralChain", &[]);
        }
    }

    fn drop_run(&self) {
        if let Some(run) = self.run.take() {
            let port = reflect_get(&run.node, "port");
            call_method(&port, "postMessage", &[object(&[("end", true.into())])]);
            reflect_set(&port, "onmessage", &JsValue::NULL);
            call_method(&run.node, "disconnect", &[]);
            call_method(&run.gain, "disconnect", &[]);
        }
    }

    fn drop_worker(&self) {
        if self.tape.borrow().is_some() {
            return;
        }
        if let Some(worker) = self.worker.take() {
            reflect_set(&worker, "onmessage", &JsValue::NULL);
            reflect_set(&worker, "onerror", &JsValue::NULL);
            call_method(&worker, "terminate", &[]);
        }
    }

    /// Let a waiting recording have the worker's blocks.
    fn send_tape(&self) {
        let (Some(worker), Some(tape)) = (self.worker.borrow().clone(), &mut *self.tape.borrow_mut()) else { return };
        if let Some(port) = tape.port.take() {
            let message = object(&[("cmd", "tape".into()), ("port", port.clone()), ("rate", tape.rate.into()), ("gain", self.preamp().into())]);
            call_method(&worker, "postMessage", &[message, Array::of1(&port).into()]);
        }
    }

    /// The recording has everything; free what only it kept.
    fn taped(self: &Rc<Self>) {
        match self.phase.get() {
            Phase::Stopped => self.drop_worker(),
            Phase::Paused => self.timer(IDLE, IDLE_MS, |a| a.release()),
            _ => {}
        }
    }

    /// Give everything back but the place in the track.
    fn release(&self) {
        self.session.set(self.session.get() + 1);
        self.drop_run();
        self.drop_worker();
    }

    fn pause(self: &Rc<Self>) {
        match self.phase.get() {
            Phase::Playing => {}
            Phase::Starting => return self.stop(),
            _ => return,
        }
        self.session.set(self.session.get() + 1);
        self.phase.set(Phase::Paused);
        self.leave();
        self.timer(IDLE, IDLE_MS, |a| a.release());
        self.render_transport();
        self.media_session();
    }

    fn play(self: &Rc<Self>) {
        let Some((key, _)) = self.current() else { return };
        crate::app::controls::set_player_source("spatial");
        let engine = reflect_get(&self.bridge("getAudioEngine", &[]), "ctx");
        let ready = self.run.borrow().as_ref().is_some_and(|r| r.key == key && r.opened && r.ctx == engine);
        if self.phase.get() != Phase::Paused || !ready {
            if !self.playing() {
                self.start();
            }
            return;
        }
        let session = self.session.get() + 1;
        self.session.set(session);
        self.cancel(IDLE);
        self.phase.set(Phase::Playing);
        self.call("resumeAutoSuspendedContext", &[]);
        call_method(&engine, "resume", &[]);
        call_method(&self.bridge("getAudioEl", &[]), "pause", &[]);
        let a = self.clone();
        spawn_local(async move { a.enter(session).await });
    }

    fn toggle(self: &Rc<Self>) {
        if self.playing() { self.pause() } else { self.play() }
    }

    fn stop(self: &Rc<Self>) {
        self.session.set(self.session.get() + 1);
        self.cancel(IDLE);
        self.phase.set(Phase::Stopped);
        self.position.set(0.0);
        self.leave();
        self.clear_scene();
        self.set_text("spatialDecoderStats", "Shown while a track plays.");
        self.status("");
        self.render_transport();
        self.media_session();
    }

    fn seek(&self, seconds: f64) {
        if !self.loaded() {
            return;
        }
        let at = seconds.clamp(0.0, self.length().unwrap_or(f64::MAX));
        self.position.set(at);
        self.post(&[("cmd", "seek".into()), ("at", at.into())]);
        self.clear_scene();
        self.render_time();
    }

    fn length(&self) -> Option<f64> {
        let opened = self.run.borrow().as_ref().is_some_and(|r| r.opened);
        if opened { Some(self.duration.get()) } else { self.current()?.1.duration_sec }
    }

    fn ended(self: &Rc<Self>) {
        if !self.playing() {
            return;
        }
        if self.settings.borrow().repeat == "one" {
            return self.seek(0.0);
        }
        let next = self.library.borrow().after_end(&self.settings.borrow(), js_sys::Math::random());
        match next {
            Some(i) => self.select(i, true),
            None => self.stop(),
        }
    }

    fn step(self: &Rc<Self>, forward: bool) {
        let next = self.library.borrow().step(forward);
        if let Some(i) = next {
            self.select(i, self.playing());
        }
    }

    fn select(self: &Rc<Self>, index: usize, play: bool) {
        let Some(key) = self.library.borrow().active().track_keys.get(index).cloned() else { return };
        let same = self.library.borrow().current_key.as_ref() == Some(&key);
        if same && self.loaded() && self.position.get() + 1.0 < self.duration.get() {
            if play && !self.playing() {
                self.play();
            }
            return;
        }
        self.library.borrow_mut().current_key = Some(key);
        self.track_changed();
        if play {
            self.start();
        } else if self.loaded() {
            self.stop();
        }
        self.save();
    }

    /// Another track is current: nothing of the last one is shown.
    fn track_changed(&self) {
        self.position.set(0.0);
        self.node(&[("play", false.into())]);
        self.clear_scene();
        self.render_list();
        self.render_now();
        self.render_transport();
    }

    fn describe(&self) {
        let (key, layout) = (self.room_set(), self.settings.borrow().layout.clone());
        let place = key.map_or_else(|| self.room(), |m| m.space_id);
        self.status(&format!("{layout} · {place}"));
    }
}

// What the sound shows ---------------------------------------------------

impl Spatial {
    /// The moments of a block that starts now. They are drawn by `tick`, with
    /// the meters: the page then wakes up and repaints once for both.
    fn receive(&self, values: &[f32]) {
        let (now, mut rest, mut first) = (self.now(), values, None);
        let mut moments = self.moments.borrow_mut();
        while let Some((&count, more)) = rest.split_first() {
            let (frame, more) = more.split_at((count as usize).min(more.len()));
            rest = more;
            let Some(&seconds) = frame.first() else { continue };
            let first = *first.get_or_insert(seconds);
            moments.push_back((now + f64::from(seconds - first) * 1000.0, frame.to_vec()));
        }
        // Nobody draws while the page sleeps.
        while moments.len() > 16 {
            moments.pop_front();
        }
    }

    fn now(&self) -> f64 {
        call_method(&reflect_get(&self.js(), "performance"), "now", &[]).and_then(|v| v.as_f64()).unwrap_or(0.0)
    }

    /// Show what is heard now; called at the rate of the meters.
    fn tick(&self) {
        let (now, mut due) = (self.now(), Vec::new());
        {
            let mut moments = self.moments.borrow_mut();
            while moments.front().is_some_and(|m| m.0 <= now) {
                due.extend(moments.pop_front().map(|m| m.1));
            }
        }
        let last = due.len();
        for (i, frame) in due.iter().enumerate() {
            self.show(frame, i + 1 == last);
        }
    }

    /// Take over a moment, and draw it if it is the `latest`.
    fn show(&self, frame: &[f32], latest: bool) {
        let Some((seconds, rest)) = frame.split_first() else { return };
        if self.phase.get() == Phase::Stopped {
            return;
        }
        let seconds = f64::from(*seconds);
        let before = self.position.replace(seconds);
        if before.floor() != seconds.floor() {
            self.render_time();
            self.media_position();
            let details = self.doc.query_selector("[data-dock=\"bottom\"]:not([hidden]) [data-drawer-panel=\"spatial-details\"]:not([hidden])");
            if self.visible.get() && details.is_ok_and(|d| d.is_some()) {
                self.post(&[("cmd", "stats".into())]);
            }
        }
        if rest.len() < SPEAKERS.len() || !self.visible.get() {
            return;
        }
        let (levels, dots) = rest.split_at(SPEAKERS.len());
        let show = self.settings.borrow().show_objects;
        let dots: Vec<Dot> = dots
            .chunks_exact(5)
            .filter(|_| show)
            .map(|d| Dot { object: d[0] as u32, at: [d[1], d[2], d[3]].map(f64::from), size: f64::from(d[4]) })
            .collect();
        if latest {
            self.count_objects(show.then_some(dots.len()));
        }
        if let Some(scene) = self.scene.borrow_mut().as_mut() {
            scene.sound(seconds, levels, dots);
            if latest {
                scene.draw_sound();
            }
        }
    }

    fn count_objects(&self, n: Option<usize>) {
        if self.shown_objects.replace(n) == n {
            return;
        }
        self.set_text("spatialObjectsBtn", &match n {
            Some(n) if n > 0 => format!("Objects · {n}"),
            _ => "Objects".into(),
        });
    }

    fn clear_scene(&self) {
        self.moments.borrow_mut().clear();
        self.count_objects(None);
        if let Some(scene) = self.scene.borrow_mut().as_mut() {
            scene.clear();
        }
    }

    fn render_time(&self) {
        let length = self.length();
        let at = self.position.get().min(length.unwrap_or(f64::MAX));
        self.set_text("spatialTimeLabel", &model::time(at));
        self.set_text("spatialDurationLabel", &length.map_or("--:--".into(), model::time));
        if let (Some(range), false) = (self.el("spatialSeekRange"), self.seeking.get()) {
            let max_s = length.unwrap_or(0.0).floor();
            let cur_s = at.floor();
            let interactive = range.matches(":hover, :focus-visible").unwrap_or(false);
            if cur_s == 0.0 || interactive {
                reflect_set(&range, "max", &max_s.into());
                reflect_set(&range, "value", &cur_s.into());
            }
            self.fill_seek(cur_s, length);
        }
    }

    fn fill_seek(&self, at: f64, length: Option<f64>) {
        let share = length.filter(|l| *l >= 1.0).map_or(0.0, |l| (at / l.floor()).min(1.0));
        crate::app::controls::paint_scrub("spatialSeekFill", share);
    }

    fn render_transport(&self) {
        let playing = self.playing();
        let track = self.current().is_some();
        self.set_disabled("spatialPlayPauseBtn", !track);
        self.set_disabled("spatialStopBtn", !self.loaded());
        self.set_disabled("spatialSeekRange", !self.loaded() || self.length().is_none());
        for id in ["spatialPrevBtn", "spatialNextBtn"] {
            self.set_disabled(id, !track);
        }
        self.set_class("spatialPlayIcon", "hidden", playing);
        self.set_class("spatialPauseIcon", "hidden", !playing);
        if let Some(button) = self.el("spatialPlayPauseBtn") {
            let _ = button.set_attribute("aria-label", if playing { "Pause" } else { "Play" });
        }
        let s = self.settings.borrow();
        self.pressed("spatialRepeatBtn", s.repeat != "off");
        self.pressed("spatialShuffleBtn", s.shuffle);
        self.set_class("spatialRepeatBadge", "hidden", s.repeat != "one");
        if let Some(button) = self.el("spatialRepeatBtn") {
            let _ = button.set_attribute("title", &format!("Repeat: {}", s.repeat));
        }
        drop(s);
        if let Ok(Some(row)) = self.doc.query_selector("#spatialPlaylistTracks [aria-current]") {
            let _ = row.class_list().toggle_with_force("playing", playing);
        }
        if let Some(dot) = self.el("spatialBarTrackDot") {
            dot.set_class_name(if playing {
                "w-2.5 h-2.5 rounded-full bg-emerald-400 shadow-[0_0_10px_rgba(52,211,153,0.9)] shrink-0"
            } else if track {
                "w-2.5 h-2.5 rounded-full bg-sky-400 shrink-0"
            } else {
                "w-2.5 h-2.5 rounded-full bg-slate-500 shrink-0"
            });
        }
        crate::app::controls::sync_source_ui();
        self.render_time();
    }

    fn render_now(&self) {
        let current = self.current();
        let tags = current.as_ref().map(|c| c.1.clone()).unwrap_or_default();
        let art = current.as_ref().and_then(|c| self.audio.borrow().get(&c.0)?.art.clone());
        let line = |parts: [&str; 3]| parts.into_iter().filter(|p| !p.is_empty()).collect::<Vec<_>>().join(" · ");
        let has = current.is_some();
        self.set_text("spatialNowTitle", if has { tags.label() } else { "No track" });
        self.set_text("spatialBarTrackName", if has { tags.label() } else { "No Spatial track" });
        self.set_text("spatialNowArtist", if has { tags.artist() } else { "Import .ec3, .m4a or .mp4 files" });
        self.set_text("spatialNowAlbum", &line([&tags.album, &tags.genre, &tags.year]));
        self.set_text("spatialAlbumArtFallback", &if has { tags.initials() } else { "♪".into() });
        if let Some(image) = self.el("spatialAlbumArt") {
            match &art {
                Some((_, url)) => {
                    if image.get_attribute("src").as_deref() != Some(url) {
                        let _ = image.set_attribute("src", url);
                    }
                }
                None => drop(image.remove_attribute("src")),
            }
            let _ = image.class_list().toggle_with_force("hidden", art.is_none());
        }
        let stream = self.stream.get();
        let joc = self.loaded() && stream.objects > 0.0;
        let codec = if joc { format!("{} JOC", tags.codec) } else { tags.codec.clone() };
        let known = |v: f64, show: String| if v > 0.0 { show } else { String::new() };
        let rate = known(tags.sample_rate, format!("{:.1} kHz", tags.sample_rate / 1000.0));
        let bitrate = known(tags.bitrate, model::bitrate(tags.bitrate));
        let channels = known(tags.channels, model::channel_layout(tags.channels));
        if let Some(chips) = self.el("spatialNowChips") {
            chips.set_text_content(None);
            for chip in [&tags.container, &codec, &bitrate, &rate, &channels].into_iter().filter(|c| !c.is_empty()) {
                let Ok(span) = self.doc.create_element("span") else { return };
                span.set_class_name("lg-pill px-2 py-0.5 text-[10px] font-mono text-slate-300");
                span.set_text_content(Some(chip));
                let _ = chips.append_child(&span);
            }
        }
        let nominal = (tags.nominal_bitrate - tags.bitrate).abs() > 1000.0;
        self.render_rows("spatialTrackDetails", &[
            ("File", tags.name.clone()),
            ("Container", tags.container),
            ("Codec", codec),
            ("Bitrate", bitrate),
            ("Nominal bitrate", known(if nominal { tags.nominal_bitrate } else { 0.0 }, model::bitrate(tags.nominal_bitrate))),
            ("Sample rate", rate),
            ("Channels", channels),
            ("Duration", tags.duration_sec.map(model::time).unwrap_or_default()),
            ("Size", known(tags.size_bytes, model::bytes(tags.size_bytes))),
            ("Composer", tags.composer),
            ("Objects", known(if joc { stream.objects } else { 0.0 }, stream.objects.to_string())),
            ("Complexity", known(if joc { stream.complexity } else { 0.0 }, stream.complexity.to_string())),
            ("Decoder delay", known(if joc { stream.latency } else { 0.0 }, format!("{} samples", stream.latency))),
        ]);
    }

    fn render_rows(&self, id: &str, rows: &[(&str, String)]) {
        let Some(list) = self.el(id) else { return };
        list.set_text_content(None);
        for (name, value) in rows.iter().filter(|r| !r.1.is_empty()) {
            let (Ok(row), Ok(dt), Ok(dd)) =
                (self.doc.create_element("div"), self.doc.create_element("dt"), self.doc.create_element("dd")) else { return };
            dt.set_text_content(Some(name));
            dd.set_text_content(Some(value));
            let _ = dd.set_attribute("title", value);
            let _ = row.append_child(&dt);
            let _ = row.append_child(&dd);
            let _ = list.append_child(&row);
        }
    }

    fn render_stats(&self, stats: &JsValue) {
        if self.phase.get() == Phase::Stopped {
            return;
        }
        let n = |key: &str| number(stats, key);
        let known = |key: &str| if n(key) == f64::from(u32::MAX) { String::new() } else { format!("{:.0}", n(key)) };
        let times = |of: &str| {
            format!("{:.2} / {:.2} / {:.2} ms", n(&format!("{of}_mean_ms")), n(&format!("{of}_p95_ms")), n(&format!("{of}_max_ms")))
        };
        self.render_rows("spatialDecoderStats", &[
            ("Profile", dom::str_prop(stats, "profile")),
            ("Downmix", known("downmix_index")),
            ("Frames decoded", known("decoded_access_units")),
            ("Decode mean/p95/max", times("decode")),
            ("Render mean/p95/max", times("render")),
            ("Total mean/p95/max", times("total")),
            ("Faster than real time", format!("{:.0}×", n("realtime_factor"))),
            ("Dropouts", self.underruns.get().to_string()),
        ]);
    }

    fn media_session(&self) {
        let session = reflect_get(&reflect_get(&self.js(), "navigator"), "mediaSession");
        if !session.is_object() {
            return;
        }
        let state = match self.phase.get() {
            Phase::Stopped => "none",
            Phase::Paused => "paused",
            _ => "playing",
        };
        reflect_set(&session, "playbackState", &state.into());
        let class: Result<js_sys::Function, _> = reflect_get(&self.js(), "MediaMetadata").dyn_into();
        let (Ok(class), Some((key, tags)), true) = (class, self.current(), self.loaded()) else {
            // The other player's track shows its own.
            reflect_set(&session, "metadata", &JsValue::NULL);
            return self.media_keys(&session, false);
        };
        let art = self.audio.borrow().get(&key).and_then(|t| t.art.clone());
        let artwork: Array = art.iter().map(|(_, url)| object(&[("src", url.as_str().into())])).collect();
        let metadata = object(&[
            ("title", tags.label().into()), ("artist", tags.artist.as_str().into()),
            ("album", tags.album.as_str().into()), ("artwork", artwork.into()),
        ]);
        if let Ok(metadata) = js_sys::Reflect::construct(&class, &Array::of1(&metadata)) {
            reflect_set(&session, "metadata", &metadata);
        }
        self.media_keys(&session, true);
    }

    fn media_keys(&self, session: &JsValue, on: bool) {
        let handlers = reflect_get(&self.js(), "__spatialMediaKeys");
        for action in ["play", "pause", "stop", "previoustrack", "nexttrack", "seekbackward", "seekforward", "seekto"] {
            let handler = if on { reflect_get(&handlers, action) } else { JsValue::NULL };
            call_method(session, "setActionHandler", &[action.into(), handler]);
        }
    }

    fn media_position(&self) {
        let session = reflect_get(&reflect_get(&self.js(), "navigator"), "mediaSession");
        if let Some(duration) = self.length().filter(|d| *d > 0.0) {
            let state = object(&[("duration", duration.into()), ("position", self.position.get().min(duration).into())]);
            call_method(&session, "setPositionState", &[state]);
        }
    }
}

// Playlists --------------------------------------------------------------

impl Spatial {
    fn render_list(&self) {
        let library = self.library.borrow();
        if let Some(select) = self.el("spatialPlaylistSelect") {
            select.set_text_content(None);
            for list in &library.playlists {
                let Ok(option) = self.doc.create_element("option") else { return };
                let _ = option.set_attribute("value", &list.id.to_string());
                option.set_text_content(Some(&format!("{} ({})", list.name, list.track_keys.len())));
                let _ = select.append_child(&option);
            }
            reflect_set(&select, "value", &library.active_id.to_string().into());
        }
        let n = library.active().track_keys.len();
        let count = |n: usize| format!("{n} track{}", if n == 1 { "" } else { "s" });
        self.set_text("spatialPlaylistMeta", &format!("{} · {}", count(n), model::time(library.seconds())));
        let size: f64 = library.tracks.values().map(|t| t.size_bytes).sum();
        self.set_text("spatialStorageLine", &if library.tracks.is_empty() {
            "Tracks stay in this browser after a reload.".into()
        } else {
            format!("{} · {} saved in this browser", count(library.tracks.len()), model::bytes(size))
        });
        let Some(list) = self.el("spatialPlaylistTracks") else { return };
        list.set_text_content(None);
        for (i, key) in library.active().track_keys.iter().enumerate() {
            let Some(tags) = library.tracks.get(key) else { continue };
            let art = self.audio.borrow().get(key).and_then(|t| t.art.clone());
            let _ = self.row(&list, i, tags, art.map(|a| a.1), library.current_key.as_ref() == Some(key));
        }
    }

    fn row(&self, list: &Element, index: usize, tags: &Tags, art: Option<String>, current: bool) -> Result<(), JsValue> {
        let make = |tag: &str, class: &str, content: &str| -> Result<Element, JsValue> {
            let el = self.doc.create_element(tag)?;
            el.set_class_name(class);
            el.set_text_content(Some(content));
            Ok(el)
        };
        let row = make("li", "spatial-track", "")?;
        if current {
            row.set_attribute("aria-current", "true")?;
            row.class_list().toggle_with_force("playing", self.playing())?;
        }
        let play = make("button", "spatial-track-play", "")?;
        play.set_attribute("type", "button")?;
        play.set_attribute("data-spatial-track", &index.to_string())?;
        let cover = match art {
            Some(url) => {
                let image = make("img", "spatial-cover", "")?;
                image.set_attribute("src", &url)?;
                image.set_attribute("alt", "")?;
                image
            }
            None => make("span", "spatial-cover", &tags.initials())?,
        };
        let names = make("span", "spatial-names", "")?;
        names.append_child(&make("span", "", tags.label())?.into())?;
        names.append_child(&make("span", "", tags.artist())?.into())?;
        for part in [cover, names, make("span", "spatial-length", &tags.duration_sec.map(model::time).unwrap_or_default())?] {
            play.append_child(&part)?;
        }
        let remove = make("button", "spatial-track-remove", "×")?;
        remove.set_attribute("type", "button")?;
        remove.set_attribute("data-spatial-remove", &index.to_string())?;
        remove.set_attribute("aria-label", &format!("Remove {}", tags.label()))?;
        row.append_child(&play)?;
        row.append_child(&remove)?;
        list.append_child(&row)?;
        Ok(())
    }

    /// After any change of the playlists.
    fn list_changed(self: &Rc<Self>, before: Option<String>) {
        let gone = self.library.borrow_mut().prune();
        for key in &gone {
            if let Some(Audio { art: Some((_, url)), .. }) = self.audio.borrow_mut().remove(key) {
                let _ = web_sys::Url::revoke_object_url(&url);
            }
            self.call("persistIdbPut", &["files".into(), format!("spatialTrack:{key}").into(), JsValue::NULL]);
        }
        if self.library.borrow().current_key != before {
            if self.loaded() {
                self.stop();
            }
            self.track_changed();
        } else {
            self.render_list();
        }
        self.save();
    }

    fn edit_library(self: &Rc<Self>, change: impl FnOnce(&mut Library)) {
        let before = self.library.borrow().current_key.clone();
        change(&mut self.library.borrow_mut());
        self.list_changed(before);
    }

    fn ask(&self, message: &str, default: &str) -> Option<String> {
        self.window.prompt_with_message_and_default(message, default).ok().flatten()
    }

    fn confirm(&self, message: &str) -> bool {
        self.window.confirm_with_message(message).unwrap_or(false)
    }

    fn save(self: &Rc<Self>) {
        // Never over a library that is still being read.
        if self.restore.get() == Restore::Done {
            self.timer(SAVE, SAVE_MS, |a| spawn_local(a.clone().store()));
        }
    }

    async fn store(self: Rc<Self>) {
        let new: Vec<(String, Audio)> =
            self.audio.borrow().iter().filter(|t| !t.1.stored).map(|(k, t)| (k.clone(), t.clone())).collect();
        let mut failed = 0;
        for (key, track) in new {
            let Some(tags) = self.library.borrow().tracks.get(&key).cloned() else { continue };
            let art = track.art.as_ref().map_or(JsValue::NULL, |a| a.0.clone());
            let record = object(&[
                ("name", tags.name.as_str().into()), ("type", reflect_get(&track.file, "type")),
                ("lastModified", tags.last_modified.into()), ("blob", track.file.clone()),
                ("artType", dom::str_prop(&art, "type").into()), ("art", art),
            ]);
            let id: JsValue = format!("spatialTrack:{key}").into();
            let _ = self.wait("persistIdbPut", &["files".into(), id.clone(), record]).await;
            // The store reports no errors (a full disk, for one).
            let keys = self.wait("persistIdbKeys", &["files".into()]).await.unwrap_or(JsValue::NULL);
            if Array::is_array(&keys) && Array::from(&keys).includes(&id, 0) {
                if let Some(track) = self.audio.borrow_mut().get_mut(&key) {
                    track.stored = true;
                }
            } else {
                failed += 1;
            }
        }
        if failed > 0 {
            self.toast(&format!("Not enough storage to keep {failed} Spatial track(s) after a reload."), "warn");
        }
        let json = serde_json::to_string(&*self.library.borrow()).unwrap_or_default();
        if let Ok(record) = js_sys::JSON::parse(&json) {
            let _ = self.wait("persistIdbPut", &["kv".into(), LIBRARY_KEY.into(), record]).await;
        }
    }

    async fn load(self: Rc<Self>) {
        let saved = self.wait("persistIdbGet", &["kv".into(), LIBRARY_KEY.into()]).await.unwrap_or(JsValue::NULL);
        let mut found = HashMap::new();
        if saved.is_object() {
            for key in Object::keys(reflect_get(&saved, "tracks").unchecked_ref::<Object>()).iter().filter_map(|k| k.as_string()) {
                let id = format!("spatialTrack:{key}").into();
                let record = self.wait("persistIdbGet", &["files".into(), id]).await.unwrap_or(JsValue::NULL);
                let blob = reflect_get(&record, "blob");
                if blob.is_object() {
                    let art = reflect_get(&record, "art");
                    let art = art.is_object().then(|| artwork(&art, &dom::str_prop(&record, "artType"))).flatten();
                    found.insert(key, Audio { file: blob, stored: true, art });
                }
            }
        }
        let json = js_sys::JSON::stringify(&saved).ok().and_then(|s| s.as_string()).unwrap_or_default();
        if let Some(library) = Library::restore(&json, |k| found.contains_key(k)) {
            // Tracks imported meanwhile join the saved ones.
            let early = self.library.replace(library);
            let mut now = self.library.borrow_mut();
            for (key, tags) in early.tracks {
                if now.tracks.insert(key.clone(), tags).is_none() || !now.active().track_keys.contains(&key) {
                    now.active_mut().track_keys.push(key);
                }
            }
            if early.current_key.is_some() {
                now.current_key = early.current_key;
            }
        }
        {
            let mut audio = self.audio.borrow_mut();
            for (key, track) in found {
                audio.entry(key).or_insert(track);
            }
        }
        self.restore.set(Restore::Done);
        self.render_list();
        self.render_now();
        self.render_transport();
        if self.audio.borrow().values().any(|t| !t.stored) {
            self.save();
        }
    }

    fn import(self: &Rc<Self>, files: &JsValue) {
        let files: Vec<JsValue> = Array::from(files).iter().collect();
        if files.is_empty() {
            return;
        }
        let before = self.library.borrow().current_key.clone();
        let mut fresh = Vec::new();
        for file in files {
            let (name, size, modified) = (dom::str_prop(&file, "name"), number(&file, "size"), number(&file, "lastModified"));
            let key = model::fingerprint(&name, size, modified);
            let mut library = self.library.borrow_mut();
            if !library.tracks.contains_key(&key) {
                library.tracks.insert(key.clone(), Tags::from_name(&name, size, modified));
                self.audio.borrow_mut().insert(key.clone(), Audio { file: file.clone(), stored: false, art: None });
                fresh.push((key.clone(), file));
            }
            if !library.active().track_keys.contains(&key) {
                library.active_mut().track_keys.push(key.clone());
            }
            library.current_key.get_or_insert(key);
        }
        self.list_changed(before);
        if !fresh.is_empty() {
            self.probe(fresh);
        }
    }

    /// Read the tags in a worker of its own, so playback never waits for it.
    fn probe(self: &Rc<Self>, files: Vec<(String, JsValue)>) {
        let left = Cell::new(files.len());
        let worker = self.new_worker(move |a, worker, message| {
            let error = reflect_get(&message, "error").as_string();
            if let Some(error) = &error {
                a.toast(&format!("Spatial: {error}"), "error");
            } else {
                a.probed(&dom::str_prop(&message, "probe"), &reflect_get(&message, "found"));
            }
            left.set(left.get() - 1);
            if left.get() == 0 || error.is_some() {
                call_method(worker, "terminate", &[]);
                a.save();
            }
        });
        let Ok(worker) = worker else { return self.toast("The Spatial worker did not start.", "error") };
        for (key, file) in files {
            call_method(&worker, "postMessage", &[object(&[("cmd", "probe".into()), ("key", key.into()), ("file", file)])]);
        }
    }

    fn probed(self: &Rc<Self>, key: &str, found: &JsValue) {
        let error = dom::str_prop(found, "probeError");
        if !error.is_empty() {
            let name = self.library.borrow().tracks.get(key).map(|t| t.name.clone()).unwrap_or_default();
            self.toast(&format!("{name}: {error}"), "error");
            // Not a file this player can open: do not keep it.
            let key = key.to_string();
            return self.edit_library(|l| {
                let current = l.current_key.clone();
                l.playlists.iter_mut().for_each(|p| p.track_keys.retain(|k| *k != key));
                if current.as_ref() == Some(&key) {
                    l.current_key = l.active().track_keys.first().cloned();
                }
            });
        }
        let art = reflect_get(found, "art");
        reflect_set(found, "art", &JsValue::UNDEFINED);
        if let Some(track) = self.audio.borrow_mut().get_mut(key) {
            track.art = if art.is_object() { artwork(&art, "") } else { None };
        }
        if let Some(json) = js_sys::JSON::stringify(found).ok().and_then(|s| s.as_string()) {
            if let Some(tags) = self.library.borrow_mut().tracks.get_mut(key) {
                tags.merge(&json);
            }
        }
        self.render_list();
        if self.library.borrow().current_key.as_deref() == Some(key) {
            self.render_now();
            self.render_transport();
        }
    }
}

/// A picture as a blob, kept outside the page's memory, and its address.
fn artwork(bytes: &JsValue, kind: &str) -> Option<(JsValue, String)> {
    let blob: web_sys::Blob = match bytes.clone().dyn_into() {
        Ok(blob) => blob,
        Err(bytes) => {
            let png = js_sys::Uint8Array::new(&bytes).get_index(0) == 0x89;
            let kind = if !kind.is_empty() { kind } else if png { "image/png" } else { "image/jpeg" };
            let options = web_sys::BlobPropertyBag::new();
            options.set_type(kind);
            web_sys::Blob::new_with_u8_array_sequence_and_options(&Array::of1(&bytes), &options).ok()?
        }
    };
    let url = web_sys::Url::create_object_url_with_blob(&blob).ok()?;
    Some((blob.into(), url))
}

// Wiring -----------------------------------------------------------------

impl Spatial {
    fn update_visible(self: &Rc<Self>) {
        let on = self.window_tab() == "spatial" && !self.doc.hidden();
        if self.visible.replace(on) != on {
            self.post(&[("cmd", "visible".into()), ("on", on.into())]);
            if on {
                self.render_time();
                self.draw_scene();
            } else if let Some(scene) = self.scene.borrow_mut().as_mut() {
                scene.release();
            }
        }
        if on && self.restore.get() == Restore::Waiting {
            self.restore.set(Restore::Running);
            spawn_local(self.clone().load());
            self.fill_rooms();
        }
    }

    fn window_tab(&self) -> String {
        dom::str_prop(&self.js(), "__uiActiveTab")
    }

    fn draw_scene(&self) {
        let Some(stage) = self.el("spatialSpeakerStage") else { return };
        let font = self.window.get_computed_style(&stage).ok().flatten()
            .and_then(|s| s.get_property_value("font-family").ok())
            .unwrap_or_else(|| "monospace".into());
        let mut slot = self.scene.borrow_mut();
        let Some(scene) = slot.as_mut() else { return };
        scene.resize(f64::from(stage.client_width()), f64::from(stage.client_height()), self.window.device_pixel_ratio(), font);
        scene.draw();
        self.place_labels(scene);
    }

    fn turn(&self, change: impl FnOnce(&View) -> (f64, f64)) {
        let mut slot = self.scene.borrow_mut();
        let Some(scene) = slot.as_mut() else { return };
        let (yaw, pitch) = change(&scene.view);
        scene.view.turn(yaw, pitch);
        scene.draw();
        self.place_labels(scene);
    }

    fn place_labels(&self, scene: &Scene) {
        if !scene.shown() {
            return;
        }
        let fed = self.settings.borrow().fed_slots();
        for (slot, name) in SPEAKERS.iter().enumerate() {
            if !fed.contains(&slot) {
                continue;
            }
            let Some(el) = self.el(&format!("spatialSpk-{name}")) else { continue };
            let p = scene.view.label(slot);
            let style = el.unchecked_ref::<HtmlElement>().style();
            let scale = p.scale.clamp(0.78, 1.12);
            let _ = style.set_property("transform", &format!("translate({:.1}px,{:.1}px) translate(-50%,-50%) scale({scale:.3})", p.x, p.y));
            let _ = style.set_property("z-index", &((p.depth + 1000.0) as i32).to_string());
        }
    }

    fn click(self: &Rc<Self>, id: &str, f: impl Fn(&Rc<Self>) + 'static) {
        self.on(id, "click", move |a, _| f(a));
    }

    /// `f` gets the element's value.
    fn on(self: &Rc<Self>, id: &str, event: &str, f: impl Fn(&Rc<Self>, String) + 'static) {
        let Some(el) = self.el(id) else { return };
        let (a, target) = (self.clone(), JsValue::from(el.clone()));
        on_simple(&el, event, move || f(&a, dom::str_prop(&target, "value")));
    }

    fn wire(self: &Rc<Self>) {
        self.click("spatialPlayPauseBtn", Self::toggle);
        self.click("spatialStopBtn", Self::stop);
        self.click("spatialPrevBtn", |a| a.step(false));
        self.click("spatialNextBtn", |a| a.step(true));
        self.click("spatialRepeatBtn", Self::next_repeat);
        self.click("spatialShuffleBtn", |a| a.edit(|s| s.shuffle = !s.shuffle));
        self.click("spatialBarTrackBtn", |a| {
            if let Some(tab) = a.el("uiTabBtn-spatial") {
                tab.unchecked_ref::<HtmlElement>().click();
            }
            if let Ok(Some(btn)) = a.doc.query_selector("[data-drawer=\"playlist\"][aria-expanded=\"false\"]") {
                btn.unchecked_ref::<HtmlElement>().click();
            }
        });
        for ev in ["pointerenter", "focus"] {
            self.on("spatialSeekRange", ev, |a, _| {
                if let Some(range) = a.el("spatialSeekRange") {
                    let max_s = a.length().unwrap_or(0.0).floor();
                    let cur_s = a.position.get().min(a.length().unwrap_or(f64::MAX)).floor();
                    reflect_set(&range, "max", &max_s.into());
                    reflect_set(&range, "value", &cur_s.into());
                }
            });
        }
        self.on("spatialSeekRange", "input", |a, v| {
            a.seeking.set(true);
            let at = v.parse().unwrap_or(0.0);
            a.set_text("spatialTimeLabel", &model::time(at));
            a.fill_seek(at, a.length());
        });
        self.on("spatialSeekRange", "change", |a, v| {
            a.seeking.set(false);
            a.seek(v.parse().unwrap_or(0.0));
        });
        self.on("spatialVolumeRange", "input", |a, v| a.edit(|s| s.volume_db = v.parse().unwrap_or(0.0)));

        let field = |id: &str, set: fn(&mut Settings, &str)| {
            self.on(id, "change", move |a, v| a.edit(|s| set(s, &v)));
        };
        field("spatialLayoutSelect", |s, v| s.layout = v.into());
        field("spatialPreampInput", |s, v| s.preamp_db = v.parse().unwrap_or(0.0f64).clamp(-60.0, 20.0));
        field("spatialDialnormSelect", |s, v| s.dialnorm_mode = v.parse().unwrap_or(1));
        field("spatialDrcSelect", |s, v| s.drc_mode = v.into());
        field("spatialDrcBoostInput", |s, v| s.drc_boost = v.parse().unwrap_or(100.0f64).clamp(0.0, 100.0));
        field("spatialDrcCutInput", |s, v| s.drc_cut = v.parse().unwrap_or(100.0f64).clamp(0.0, 100.0));
        field("spatialValidationSelect", |s, v| s.validation_profile = v.into());
        field("spatialOamdTrimSelect", |s, v| s.oamd_trim = v.parse().unwrap_or(0));
        self.on("spatialSelGain", "change", |a, v| {
            let db = v.parse().unwrap_or(0.0f64).clamp(-40.0, 20.0);
            a.edit(|s| s.edit_channel(a.selected.get(), |c| c.gain_db = db));
        });
        self.click("spatialObjectsBtn", |a| {
            a.edit(|s| s.show_objects = !s.show_objects);
            a.clear_scene();
        });
        let all = |id: &str, set: fn(&mut model::Channel)| {
            self.click(id, move |a| {
                a.edit(|s| {
                    for slot in s.fed_slots() {
                        s.edit_channel(slot, set);
                    }
                })
            });
        };
        all("spatialMuteAllBtn", |c| c.muted = true);
        all("spatialUnmuteAllBtn", |c| c.muted = false);
        all("spatialClearSoloBtn", |c| c.solo = false);

        self.on("spatialRoomSelect", "change", |a, id| a.pick_room(&id));
        self.on("ashSpaceSelect", "change", |a, _| a.render_room());
        self.click("spatialGenerateBtn", |a| spawn_local(a.clone().generate()));

        self.on("spatialPlaylistSelect", "change", |a, id| a.edit_library(|l| l.switch(id.parse().unwrap_or(1))));
        self.click("spatialPlaylistNewBtn", |a| {
            let next = a.library.borrow().next_id;
            if let Some(name) = a.ask("Playlist name:", &format!("Playlist {next}")) {
                a.edit_library(|l| l.add_playlist(&name));
            }
        });
        self.click("spatialPlaylistRenameBtn", |a| {
            let name = a.library.borrow().active().name.clone();
            if let Some(name) = a.ask("Playlist name:", &name).filter(|n| !n.trim().is_empty()) {
                a.edit_library(|l| l.active_mut().name = name.trim().into());
            }
        });
        self.click("spatialPlaylistDeleteBtn", |a| {
            let (count, list) = (a.library.borrow().playlists.len(), a.library.borrow().active().clone());
            if count == 1 {
                a.toast("This is the only playlist.", "warn");
            } else if list.track_keys.is_empty() || a.confirm(&format!("Delete “{}” with its {} tracks?", list.name, list.track_keys.len())) {
                a.edit_library(Library::delete_playlist);
            }
        });
        self.click("spatialPlaylistClearBtn", |a| {
            let list = a.library.borrow().active().clone();
            if !list.track_keys.is_empty() && a.confirm(&format!("Remove all {} tracks from “{}”?", list.track_keys.len(), list.name)) {
                a.edit_library(|l| {
                    l.active_mut().track_keys.clear();
                    l.current_key = None;
                });
            }
        });
        if let Some(input) = self.el("spatialFileInput") {
            let (a, el) = (self.clone(), JsValue::from(input.clone()));
            on_simple(&input, "change", move || {
                a.import(&reflect_get(&el, "files"));
                reflect_set(&el, "value", &"".into());
            });
        }
        let a = self.clone();
        let drop = Closure::<dyn FnMut(JsValue)>::new(move |files: JsValue| a.import(&files)).into_js_value();
        for id in ["spatialSection", "spatialDrop"] {
            self.call("bindDropZone", &[id.into(), drop.clone()]);
        }
        self.wire_list();
        self.wire_stage();
        self.wire_keys();
        let a = self.clone();
        on_simple(&dom::document_js(&self.doc), "visibilitychange", move || a.update_visible());
    }

    fn next_repeat(self: &Rc<Self>) {
        self.edit(|s| {
            s.repeat = match s.repeat.as_str() {
                "off" => "all",
                "all" => "one",
                _ => "off",
            }
            .into()
        });
    }

    fn wire_list(self: &Rc<Self>) {
        let Some(list) = self.el("spatialPlaylistTracks") else { return };
        let a = self.clone();
        on_event(&list, "click", move |ev| {
            let Ok(target) = reflect_get(&ev, "target").dyn_into::<Element>() else { return };
            let Ok(Some(button)) = target.closest("button") else { return };
            if let Ok(i) = dom::attr(&button, "data-spatial-track").parse() {
                a.select(i, true);
            } else if let Ok(i) = dom::attr(&button, "data-spatial-remove").parse::<usize>() {
                let key = a.library.borrow().active().track_keys.get(i).cloned();
                if let Some(key) = key {
                    a.edit_library(|l| l.remove(&key));
                }
            }
        });
    }

    /// Highlight a speaker in the room and among the levels; `open` shows the levels.
    fn select_speaker(&self, slot: usize, open: bool) {
        if !self.settings.borrow().fed_slots().contains(&slot) {
            return;
        }
        self.selected.set(slot);
        self.render_settings();
        if let (true, Ok(Some(button))) = (open, self.doc.query_selector("[data-drawer=\"spatial-details\"][aria-expanded=\"false\"]")) {
            button.unchecked_ref::<HtmlElement>().click();
        }
    }

    fn speaker_button(self: &Rc<Self>, slot: usize, kind: &'static str, open: bool, label: &str, title: &str) -> Option<Element> {
        let button = self.doc.create_element("button").ok()?;
        for (key, value) in [("type", "button"), ("data-spatial", kind), ("title", &format!("{title} {}", SPEAKERS[slot]))] {
            let _ = button.set_attribute(key, value);
        }
        button.set_class_name(if kind == "select" { "lg-pill" } else { "lg-btn" });
        button.set_text_content(Some(label));
        let a = self.clone();
        on_simple(&button, "click", move || match kind {
            "solo" => a.edit(|s| s.edit_channel(slot, |c| c.solo = !c.solo)),
            "mute" => a.edit(|s| s.edit_channel(slot, |c| c.muted = !c.muted)),
            _ => a.select_speaker(slot, open),
        });
        Some(button)
    }

    fn wire_stage(self: &Rc<Self>) {
        let Some(stage) = self.el("spatialSpeakerStage") else { return };
        let all = [("select", "", "Select"), ("solo", "S", "Solo"), ("mute", "M", "Mute")];
        for (kind, list_id, buttons) in [("Spk", "spatialChannelRows", &all[..1]), ("Lvl", "spatialLevelRows", &all[..])] {
            let Some(list) = self.el(list_id) else { return };
            for (slot, name) in SPEAKERS.iter().enumerate() {
                let Ok(row) = self.doc.create_element("div") else { return };
                row.set_id(&format!("spatial{kind}-{name}"));
                if kind == "Spk" {
                    row.set_class_name("spatial-spk");
                }
                for &(kind, label, title) in buttons {
                    let Some(button) = self.speaker_button(slot, kind, list_id == "spatialChannelRows", if label.is_empty() { name } else { label }, title) else { return };
                    let _ = row.append_child(&button);
                }
                let _ = list.append_child(&row);
            }
        }

        // Pointer and view at the start of a drag.
        let drag: Rc<Cell<Option<[f64; 4]>>> = Rc::default();
        let (a, d, s) = (self.clone(), drag.clone(), JsValue::from(stage.clone()));
        on_event(&stage, "pointerdown", move |ev| {
            let on_button = reflect_get(&ev, "target").dyn_into::<Element>().is_ok_and(|t| t.closest("button").is_ok_and(|b| b.is_some()));
            if let (false, Some(scene)) = (on_button, a.scene.borrow().as_ref()) {
                d.set(Some([number(&ev, "clientX"), number(&ev, "clientY"), scene.view.yaw, scene.view.pitch]));
                call_method(&s, "setPointerCapture", &[reflect_get(&ev, "pointerId")]);
            }
        });
        let (a, d) = (self.clone(), drag.clone());
        on_event(&stage, "pointermove", move |ev| {
            if let Some([x, y, yaw, pitch]) = d.get() {
                let (dx, dy) = (number(&ev, "clientX") - x, number(&ev, "clientY") - y);
                a.turn(|_| (yaw - dx * 0.01, pitch + dy * 0.008));
            }
        });
        let (d, a, s) = (drag.clone(), self.clone(), stage.clone());
        on_event(&stage, "pointerup", move |ev| {
            let Some([x, y, ..]) = d.take() else { return };
            let (at_x, at_y) = (number(&ev, "clientX"), number(&ev, "clientY"));
            if (at_x - x).hypot(at_y - y) > 4.0 {
                return;
            }
            // A click
            let corner = s.get_bounding_client_rect();
            let (x, y) = (at_x - corner.left() - f64::from(s.client_left()), at_y - corner.top() - f64::from(s.client_top()));
            let hit = a.scene.borrow().as_ref().and_then(|scene| scene.hit(x, y));
            if let Some(slot) = hit {
                a.select_speaker(slot, true);
            }
        });
        on_simple(&stage, "pointercancel", move || drag.set(None));
        let a = self.clone();
        on_event(&stage, "keydown", move |ev| {
            let step = if dom::bool_prop(&ev, "shiftKey") { 0.25 } else { 0.1 };
            let (yaw, pitch) = match dom::str_prop(&ev, "key").as_str() {
                "ArrowLeft" => (step, 0.0),
                "ArrowRight" => (-step, 0.0),
                "ArrowUp" => (0.0, -step),
                "ArrowDown" => (0.0, step),
                _ => return,
            };
            call_method(&ev, "preventDefault", &[]);
            // Not also seek or change the volume.
            call_method(&ev, "stopPropagation", &[]);
            a.turn(|v| (v.yaw + yaw, v.pitch + pitch));
        });
        self.click("spatialResetViewBtn", |a| a.turn(|_| View::HOME));

        let a = self.clone();
        let resized = Closure::<dyn FnMut()>::new(move || a.draw_scene()).into_js_value();
        if let Ok(class) = reflect_get(&self.js(), "ResizeObserver").dyn_into::<js_sys::Function>() {
            if let Ok(observer) = js_sys::Reflect::construct(&class, &Array::of1(&resized)) {
                call_method(&observer, "observe", &[stage.into()]);
                if let Some(bars) = self.el("spatialLevelCanvas").and_then(|c| c.parent_element()) {
                    call_method(&observer, "observe", &[bars.into()]);
                }
            }
        }
    }

    fn wire_keys(self: &Rc<Self>) {
        let a = self.clone();
        // Capture phase: Spatial transport/seek/volume shortcuts when Spatial is active
        // in the universal player bar (Space is handled uniformly in app/controls.rs).
        dom::on_capture(&dom::document_js(&self.doc), "keydown", move |ev| {
            let active = a.window_tab() == "spatial" || crate::app::controls::player_source() == "spatial";
            if !active || ["metaKey", "ctrlKey", "altKey"].iter().any(|k| dom::bool_prop(&ev, k)) {
                return;
            }
            let target = reflect_get(&ev, "target").dyn_into::<Element>();
            if target.is_ok_and(|t| t.closest("input, select, textarea, button, summary, #spatialSpeakerStage").is_ok_and(|f| f.is_some())) {
                return;
            }
            let by = if dom::bool_prop(&ev, "shiftKey") { 30.0 } else { 5.0 };
            let volume = |change: f64| a.edit(|s| s.volume_db = (s.volume_db + change).clamp(-60.0, 12.0));
            match dom::str_prop(&ev, "key").as_str() {
                "ArrowLeft" => a.seek(a.position.get() - by),
                "ArrowRight" => a.seek(a.position.get() + by),
                "ArrowUp" => volume(2.0),
                "ArrowDown" => volume(-2.0),
                "n" | "N" => a.step(true),
                "p" | "P" => a.step(false),
                "r" | "R" => a.next_repeat(),
                "s" | "S" => a.edit(|s| s.shuffle = !s.shuffle),
                _ => return,
            }
            call_method(&ev, "preventDefault", &[]);
            call_method(&ev, "stopPropagation", &[]);
        });
        let keys = Object::new();
        let add = |name: &str, f: fn(&Rc<Self>, f64)| {
            let a = self.clone();
            let handler = Closure::<dyn FnMut(JsValue)>::new(move |e: JsValue| f(&a, number(&e, "seekTime")));
            reflect_set(&keys, name, &handler.into_js_value());
        };
        add("play", |a, _| a.play());
        add("pause", |a, _| a.pause());
        add("stop", |a, _| a.stop());
        add("previoustrack", |a, _| a.step(false));
        add("nexttrack", |a, _| a.step(true));
        add("seekbackward", |a, _| a.seek(a.position.get() - 5.0));
        add("seekforward", |a, _| a.seek(a.position.get() + 5.0));
        add("seekto", |a, at| a.seek(at));
        reflect_set(&self.js(), "__spatialMediaKeys", &keys);
    }
}

/// The workspace tab changed.
pub fn tab_changed() {
    if let Some(player) = PLAYER.with_borrow(|p| p.clone()) {
        player.update_visible();
    }
}

/// Drive one frame of the Spatial player from the engine's meter tick without JS reflection.
pub fn tick() {
    PLAYER.with_borrow(|p| {
        if let Some(player) = p {
            player.tick();
        }
    });
}

/// Toggle Spatial playback from the universal Spacebar shortcut.
pub fn toggle_playback() {
    if let Some(player) = PLAYER.with_borrow(|p| p.clone()) {
        if player.current().is_some() {
            player.toggle();
        } else {
            player.toast("Import a Spatial track (.ec3, .m4a, .mp4) to play.", "warn");
        }
    }
}

/// Whether Spatial is actively playing or paused with a loaded stream.
pub fn active_or_loaded() -> bool {
    PLAYER.with_borrow(|p| p.as_ref().is_some_and(|a| a.loaded()))
}

/// Whether Spatial has a track selected in its library.
pub fn has_track() -> bool {
    PLAYER.with_borrow(|p| p.as_ref().is_some_and(|a| a.current().is_some()))
}

/// Sync shared player volume & mute from the universal player bar into Spatial.
pub fn sync_player_volume(db: f64, _muted: bool) {
    let Some(player) = PLAYER.with_borrow(|p| p.clone()) else { return };
    {
        let mut s = player.settings.borrow_mut();
        s.volume_db = db;
    }
    if let Some(el) = player.el("spatialVolumeRange") {
        reflect_set(&el, "value", &db.to_string().into());
    }
    player.set_text("spatialVolumeVal", &format!("{db:.1} dB"));
    player.set_volume();
}

/// A room or listener is being downloaded; `None`: finished.
pub fn show_download(progress: Option<&ash_data::Progress>) {
    let Some(a) = PLAYER.with_borrow(Clone::clone) else { return };
    let Some(p) = progress else {
        let size = a.el("spatialGenProgressPct").and_then(|e| e.text_content()).unwrap_or_default();
        a.progress(1.0, "Downloaded");
        a.set_text("spatialGenProgressPct", &size);
        return a.hide_bar(1500);
    };
    a.cancel(BAR);
    a.downloaded.set(true);
    a.set_class("spatialGenProgressWrap", "hidden", false);
    a.progress(p.share.unwrap_or(0.0), &p.what);
    a.set_text("spatialGenProgressPct", &p.size);
    if a.phase.get() == Phase::Starting {
        a.status(&format!("{} {}", p.what, p.size));
    }
}

/// The Room panel has other settings, or with `new_data` another file.
pub fn room_changed(new_data: bool) {
    if let Some(player) = PLAYER.with_borrow(Clone::clone) {
        if new_data && player.settings.borrow().brir_set_meta.is_some() {
            player.keep_set(None);
        }
        player.follow();
    }
}

/// Record the player: the port that gets its sound (planar blocks, null at the
/// end) and the sample rate. It may start before or during playback, and gets
/// nothing while the player is silent.
pub fn start_tape() -> Result<(JsValue, f64), JsValue> {
    let player = PLAYER.with_borrow(Clone::clone).ok_or("The Spatial player is not available.")?;
    let ctx = player.call("ensureAudioContextInitialized", &[]);
    let rate = number(&ctx, "sampleRate");
    if rate <= 0.0 {
        return Err("There is no audio output.".into());
    }
    let channel = web_sys::MessageChannel::new()?;
    player.tape.replace(Some(Recorded { port: Some(channel.port1().into()), rate }));
    player.send_tape();
    Ok((channel.port2().into(), rate))
}

pub fn end_tape() {
    let Some(player) = PLAYER.with_borrow(Clone::clone) else { return };
    let Some(tape) = player.tape.take() else { return };
    match tape.port {
        // It never played.
        Some(port) => drop(call_method(&port, "postMessage", &[JsValue::NULL])),
        None => player.post(&[("cmd", "untape".into())]),
    }
}

/// Immediately discard a paused Spatial worker when the tab is hidden to reclaim 40-60 MB.
pub fn on_hidden() {
    let Some(player) = PLAYER.with_borrow(Clone::clone) else { return };
    if player.phase.get() == Phase::Paused && player.tape.borrow().is_none() {
        player.cancel(IDLE);
        player.release();
    }
}

pub fn init(window: &Window) {
    let Some(doc) = window.document() else { return };
    let canvas = |id| dom::by_id(&doc, id);
    let (Some(room), Some(sound), Some(bars)) = (canvas("spatialRoomCanvas"), canvas("spatialSoundCanvas"), canvas("spatialLevelCanvas")) else { return };
    let player = Rc::new(Spatial {
        window: window.clone(),
        doc,
        settings: RefCell::default(),
        library: RefCell::default(),
        audio: RefCell::default(),
        restore: Cell::new(Restore::Waiting),
        phase: Cell::new(Phase::Stopped),
        session: Cell::new(0),
        worker: RefCell::default(),
        run: RefCell::default(),
        stream: Cell::default(),
        position: Cell::new(0.0),
        duration: Cell::new(0.0),
        seeking: Cell::new(false),
        moments: RefCell::default(),
        scene: RefCell::new(Scene::new(room, sound, bars)),
        selected: Cell::new(0),
        visible: Cell::new(false),
        shown_objects: Cell::new(None),
        underruns: Cell::new(0),
        generating: Cell::new(false),
        set_used: RefCell::default(),
        fetched: Cell::new(0.0),
        downloaded: Cell::new(false),
        render_ms: Cell::new(0.0),
        making: Default::default(),
        timers: Default::default(),
        tape: RefCell::default(),
    });
    player.wire();
    player.sync();
    // For the page's scripts: undo, the room list, and whoever needs the
    // output for itself.
    let expose = |name: &str, f: fn(&Rc<Spatial>)| {
        let a = player.clone();
        reflect_set(&dom::window_js(window), name, &Closure::<dyn FnMut()>::new(move || f(&a)).into_js_value());
    };
    expose("syncSpatialPanel", Spatial::sync);
    expose("spatialTick", |a| a.tick());
    expose("syncSpatialRooms", |a| {
        if a.restore.get() != Restore::Waiting {
            a.fill_rooms();
        }
    });
    expose("stopSpatial", |a| {
        if a.loaded() {
            a.stop();
        }
    });
    PLAYER.set(Some(player));
    tab_changed();
}
