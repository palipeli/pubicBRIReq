//! Undo and redo: a poll compares the parts of the state that are the user's with
//! the last snapshot, so nothing has to announce its changes. Snapshots are JSON
//! texts; a BRIR's samples never change once loaded and are shared by reference.
//! The history is kept across visits.

use std::{cell::{Cell, RefCell}, collections::{HashMap, HashSet}, rc::Rc};

use app_core::undo::{self as rules, UNDO_STACK_MAX};
use js_sys::{Float32Array, JsString, WeakMap};
use serde_json::json;
use wasm_bindgen::{JsCast, JsValue};

use super::{ash_synth, brir, calc, cores, files, graph, persist, state::target, surround, toast};
use crate::{args, js::*, obj};

const IEM_KEYS: [&str; 2] = ["iemPointsL", "iemPointsR"];
const SETTINGS: [&str; 18] = [
    "iemLoaded", "iemLabel", "speakerTargetId", "anchorMode", "offsetTrimDb",
    "preset", "presetFileName", "apoOverlay", "smoothOctaves", "smoothDomain",
    "brirTimeWindow", "brirNorm1k", "brirNormLinear", "brirSumMode", "channelOrder",
    "upmix71", "spatial", "visibleCurves",
];
const BRIR: [&str; 11] = [
    "brirLoaded", "brirFileName", "brirNumChannels", "brirLengthSamples", "brirFftSize", "brirPreparedFromPreset",
    "sampleRate", "brirExportScale", "brirMaxAmpEst", "brirCropSamples", "brirProvenance",
];

thread_local! {
    /// Cached serialized `{iemPointsL, iemPointsR}` keyed by JS array identity:
    /// avoids re-stringifying and duplicating ~60-100 KB of IEM points on every undo step.
    static LAST_IEM: RefCell<Option<(J, J, Rc<JsString>)>> = const { RefCell::new(None) };
}

fn snapshot_iem(l: J, r: J) -> Rc<JsString> {
    LAST_IEM.with_borrow_mut(|slot| {
        if let Some((pl, pr, s)) = slot.as_ref() {
            if *pl == l && *pr == r {
                return s.clone();
            }
        }
        let part = J::object();
        part.set("iemPointsL", &l);
        part.set("iemPointsR", &r);
        let text = Rc::new(js_sys::JSON::stringify(&part.0).unwrap_or_else(|_| "{}".into()));
        *slot = Some((l, r, text.clone()));
        text
    })
}

#[derive(Clone)]
struct Snapshot {
    settings: JsString,
    iem: Rc<JsString>,
    brir: JsString,
    channels: RefCell<Option<J>>,
    blob: RefCell<Option<(String, Vec<usize>)>>, // id and channel lengths in the store
}

impl Snapshot {
    fn take() -> Snapshot {
        let s = state();
        let text = |keys: &[&str]| {
            let part = J::object();
            for key in keys {
                part.set(key, s.get(key));
            }
            js_sys::JSON::stringify(&part.0).unwrap_or_else(|_| "{}".into())
        };
        Snapshot {
            settings: text(&SETTINGS),
            iem: snapshot_iem(s.get("iemPointsL"), s.get("iemPointsR")),
            brir: text(&BRIR),
            channels: RefCell::new(s.get("brirRawChannels").opt()),
            blob: RefCell::default(),
        }
    }

    fn same(&self, other: &Snapshot) -> bool {
        self.settings == other.settings
            && (Rc::ptr_eq(&self.iem, &other.iem) || *self.iem == *other.iem)
            && self.brir == other.brir
            && *self.channels.borrow() == *other.channels.borrow()
    }

    fn blob_id(&self) -> Option<String> {
        self.blob.borrow().as_ref().map(|b| b.0.clone())
    }

    fn parts(&self) -> [J; 2] {
        let settings = js_sys::JSON::parse(&String::from(&self.settings)).map_or(UNDEF, J);
        let iem = js_sys::JSON::parse(&String::from(&*self.iem)).map_or(UNDEF, J);
        if settings.some() && iem.some() {
            for key in IEM_KEYS {
                if iem.has(key) {
                    settings.set(key, iem.get(key));
                }
            }
        }
        let brir = js_sys::JSON::parse(&String::from(&self.brir)).map_or(UNDEF, J);
        [settings, brir]
    }
}

struct Step {
    snap: Snapshot,
    label: String,
}

#[derive(Default)]
struct History {
    undo: Vec<Step>,
    redo: Vec<Step>,
    last: Option<Snapshot>,
    pushed_at: f64,
    tick: u64,
    seen: u64,
}

thread_local! {
    static HISTORY: RefCell<History> = RefCell::default();
    static VERSION: Cell<u64> = const { Cell::new(1) };
    static BUSY: Cell<u32> = const { Cell::new(0) };
    static RESTORING: Cell<bool> = const { Cell::new(false) };
    // Channels -> id of their blob in the store.
    static BLOBS: WeakMap = WeakMap::new();
    static DIRTY: Cell<bool> = const { Cell::new(false) };
    static SAVING: Cell<bool> = const { Cell::new(false) };
    static TIMER: Cell<Option<gloo_timers::callback::Timeout>> = const { Cell::new(None) };
}

/// No undo step is recorded while one of these lives (a generation that tries out
/// settings, a restore).
pub struct Paused;

impl Paused {
    pub fn new() -> Paused {
        BUSY.set(BUSY.get() + 1);
        Paused
    }
}

impl Drop for Paused {
    fn drop(&mut self) {
        BUSY.set(BUSY.get() - 1);
    }
}

/// The state may have changed.
pub fn bump() {
    VERSION.set(VERSION.get() + 1);
}

pub fn paused() -> bool {
    BUSY.get() > 0
}

/// Whether the last visit is being brought back: its settings are no changes.
pub fn restoring() -> bool {
    RESTORING.get()
}

fn set_last(snap: Snapshot) {
    HISTORY.with_borrow_mut(|h| {
        h.last = Some(snap);
        h.seen = VERSION.get();
    });
}

fn push(stack: &mut Vec<Step>, snap: Snapshot, label: String) {
    stack.push(Step { snap, label });
    if stack.len() > UNDO_STACK_MAX {
        stack.remove(0);
    }
}

fn sync_buttons() {
    HISTORY.with_borrow(|h| {
        for (name, stack, verb, keys) in [("undoBtn", &h.undo, "Undo", "Ctrl/Cmd+Z"), ("redoBtn", &h.redo, "Redo", "Ctrl+Shift+Z")] {
            let button = id(name);
            let top = stack.last();
            button.set("disabled", top.is_none());
            button.class("opacity-40", top.is_none());
            button.class("pointer-events-none", top.is_none());
            button.set("title", match top {
                Some(step) => format!("{verb}: {} ({keys})", step.label),
                None => format!("{verb} ({keys}) — nothing to {}", verb.to_lowercase()),
            });
        }
    });
}

fn poll() {
    let hidden = super::quick::hidden();
    let run = HISTORY.with_borrow_mut(|h| {
        h.tick += 1;
        rules::poll_decision(false, paused(), h.last.is_some(), hidden, VERSION.get(), h.seen, h.tick) == rules::POLL_RUN_HASH
    });
    if run {
        record();
    }
}

/// A change that is no step of the user's: what came before it is recorded first.
pub fn without_step(change: impl FnOnce()) {
    if paused() {
        return change();
    }
    record();
    change();
    set_last(Snapshot::take());
    save_soon();
}

fn record() {
    persist::save_settings();
    let now = Snapshot::take();
    let changed = HISTORY.with_borrow_mut(|h| {
        h.seen = VERSION.get();
        let Some(last) = h.last.take() else { return false };
        if last.same(&now) {
            h.last = Some(last);
            return false;
        }
        let same_brir = *last.channels.borrow() == *now.channels.borrow();
        let describe = |s: &Snapshot, channels: i32| {
            let [j, b] = s.parts();
            json!({ "j": j.value(), "b": b.value(), "_chRef": channels })
        };
        let label = rules::undo_diff_label(&describe(&last, 0), &describe(&now, !same_brir as i32));
        // Typing, dragging: one step for a burst.
        let at = crate::js::now();
        if rules::should_push(h.undo.last().map(|s| s.label.as_str()), &label, at, h.pushed_at) {
            push(&mut h.undo, last, label);
            h.redo.clear();
            h.pushed_at = at;
        }
        h.last = Some(now);
        true
    });
    if changed {
        sync_buttons();
        save_soon();
    }
}

fn set_value(name: &str, value: J) {
    if value.some() {
        id(name).set("value", js_string(&value.0));
    }
}

async fn apply(snap: Snapshot) {
    let _paused = Paused::new();
    load_channels(&snap).await;
    let s = state();
    let [settings, brir_part] = snap.parts();
    for key in IEM_KEYS.iter().chain(&SETTINGS) {
        // One that an older version did not save stays.
        if settings.has(key) {
            s.set(key, settings.get(key));
        }
    }
    for key in BRIR {
        s.set(key, brir_part.get(key));
    }
    s.set("brirRawChannels", snap.channels.borrow().clone().unwrap_or(NULL));
    engine().set("brirBufferCacheKey", "");

    set_value("speakerTargetSelect", s.get("speakerTargetId"));
    for name in ["headerTargetBadge", "speakerTargetLegendLabel"] {
        text_of(name, &target().label);
    }
    let visible = s.get("visibleCurves");
    id("targetBoundsBtn").call("setAttribute", args!["aria-pressed", if visible.get("targetBounds").0 == false { "false" } else { "true" }]);
    for button in doc().all(".legend-toggle") {
        button.class("opacity-45", !visible.get(&button.at("dataset.curve").text()).truthy());
    }
    set_value("brirSumMode", s.get("brirSumMode"));
    set_value("channelMapSelect", s.get("channelOrder"));
    set_value("brirTimeWindow", s.get("brirTimeWindow"));
    set_value("smoothDomainMode", s.get("smoothDomain"));
    id("brirNorm1kToggle").set("checked", s.bool("brirNorm1k"));
    graph::show_trim();
    graph::set_anchor(&s.str("anchorMode"));
    files::set_smoothing(s.f64_or("smoothOctaves", 0.0));
    win().call("syncSpatialPanel", &[]);
    brir::analyze();
    files::refresh_all();
    calc::recalculate(false);
    surround::restored();
    set_last(Snapshot::take());
    sync_buttons();
}

fn step(back: bool) {
    let taken = HISTORY.with_borrow_mut(|h| {
        let (from, to) = if back { (&mut h.undo, &mut h.redo) } else { (&mut h.redo, &mut h.undo) };
        let step = from.pop()?;
        push(to, Snapshot::take(), step.label.clone());
        Some(step)
    });
    let Some(Step { snap, label }) = taken else {
        return toast(&format!("Nothing to {}.", if back { "undo" } else { "redo" }), "info");
    };
    ash_synth::cancel_auto();
    spawn(async move {
        // Analyzed later, the BRIR would count as a new change and end the redo list.
        cores::renew_ash_soon();
        cores::init_ash().await;
        apply(snap).await;
        save_soon();
        toast(&format!("{}: {label}", if back { "Undid" } else { "Redid" }), "info");
    });
}

fn save_soon() {
    DIRTY.set(true);
    TIMER.set(Some(gloo_timers::callback::Timeout::new(800, || spawn(save()))));
}

/// The snapshot as stored. `fresh` collects channels the store does not have yet.
fn stored_form(snap: &Snapshot, stored: &HashSet<String>, fresh: &mut HashMap<String, J>) -> J {
    if let Some(channels) = &*snap.channels.borrow() {
        let key: &js_sys::Object = channels.0.unchecked_ref();
        let id = BLOBS.with(|b| b.get(key).as_string()).unwrap_or_else(|| {
            thread_local!(static SEQUENCE: Cell<u32> = const { Cell::new(0) });
            SEQUENCE.set(SEQUENCE.get() + 1);
            let id = format!("b{}_{}", js_sys::Date::now(), SEQUENCE.get());
            BLOBS.with(|b| b.set(key, &id.as_str().into()));
            id
        });
        if !stored.contains(&id) {
            fresh.insert(id.clone(), channels.clone());
        }
        *snap.blob.borrow_mut() = Some((id, channels.iter().map(|c| c.len()).collect()));
    }
    let [j, b] = snap.parts();
    let (id, lengths) = match &*snap.blob.borrow() {
        Some((id, lengths)) => (id.as_str().into(), lengths.iter().map(|n| J::from(*n as u32)).collect()),
        None => (NULL, NULL),
    };
    obj! { "j" => j, "b" => b, "brirBlobId" => id, "chLens" => lengths }
}

async fn save() {
    if SAVING.get() {
        return save_soon();
    }
    if !DIRTY.replace(false) {
        return;
    }
    SAVING.set(true);
    if let Err(e) = write().await {
        warn("Undo history not saved:", &e);
    }
    SAVING.set(false);
    if DIRTY.get() {
        save_soon();
    }
}

async fn write() -> R<()> {
    let stored: HashSet<String> = persist::keys("brirBlobs").await.into_iter().collect();
    let mut fresh = HashMap::new();
    let current = stored_form(&Snapshot::take(), &stored, &mut fresh);
    let (mut undo, mut redo) = HISTORY.with_borrow(|h| {
        let mut form = |stack: &[Step]| -> Vec<J> {
            stack[rules::persist_window_start(stack.len())..].iter()
                .map(|s| obj! { "label" => s.label.as_str(), "snap" => stored_form(&s.snap, &stored, &mut fresh) })
                .collect()
        };
        (form(&h.undo), form(&h.redo))
    });
    let blob = |snap: &J| snap.get("brirBlobId").0.as_string().map(|id| (id, 4 * snap.get("chLens").iter().map(|n| n.num() as u64).sum::<u64>()));
    let sizes: HashMap<String, u64> = undo.iter().chain(&redo).filter_map(|s| blob(&s.get("snap"))).chain(blob(&current)).collect();
    let ids = |steps: &[J]| steps.iter().map(|s| blob(&s.get("snap")).map(|b| b.0)).collect::<Vec<_>>();
    let current_id = blob(&current).map(|b| b.0);
    let (skip_undo, skip_redo) = rules::plan_persist_eviction(&ids(&undo), &ids(&redo), &sizes, current_id.as_deref());
    undo.drain(..skip_undo);
    redo.drain(..skip_redo);
    let mut used: HashSet<String> = ids(&undo).into_iter().chain(ids(&redo)).chain([current_id]).flatten().collect();
    for id in &used {
        let Some(channels) = fresh.get(id) else { continue };
        let all = Float32Array::new_with_length(channels.iter().map(|c| c.len() as u32).sum());
        let mut at = 0;
        for c in channels.iter() {
            all.set(&c.0, at);
            at += c.len() as u32;
        }
        persist::put("brirBlobs", id, &all.buffer().into()).await?;
    }
    let list = |steps: Vec<J>| steps.into_iter().collect::<J>();
    persist::put("kv", "historyV1", &obj! {
        "undo" => list(undo), "redo" => list(redo), "current" => current, "savedAt" => js_sys::Date::now(),
    }).await?;
    // Steps too old to be saved may still need their blob in this session.
    HISTORY.with_borrow(|h| {
        let gone = h.undo.iter().chain(&h.redo).filter(|s| s.snap.channels.borrow().is_none());
        used.extend(gone.filter_map(|s| s.snap.blob_id()));
    });
    for id in stored.difference(&used) {
        persist::put("brirBlobs", id, &NULL).await?;
    }
    let stored: HashSet<String> = persist::keys("brirBlobs").await.into_iter().collect();
    HISTORY.with_borrow(|h| {
        // Older steps read their channels from the store when undone to.
        for step in h.undo.iter().chain(&h.redo) {
            if step.snap.blob_id().is_some_and(|id| stored.contains(&id)) {
                *step.snap.channels.borrow_mut() = None;
            }
        }
    });
    brir::keep_soon();
    Ok(())
}

/// The name of these channels in the store, if they are in it.
pub fn blob_id(channels: &J) -> Option<String> {
    BLOBS.with(|b| b.get(channels.0.dyn_ref()?).as_string())
}

async fn load_channels(snap: &Snapshot) {
    if snap.channels.borrow().is_some() {
        return;
    }
    let Some((id, lengths)) = snap.blob.borrow().clone() else { return };
    // Steps of one BRIR share its channels.
    let held = HISTORY.with_borrow(|h| {
        h.last.iter().chain(h.undo.iter().chain(&h.redo).map(|s| &s.snap))
            .filter_map(|s| s.channels.borrow().clone())
            .find(|c| BLOBS.with(|b| b.get(c.0.unchecked_ref()).as_string()).as_ref() == Some(&id))
    });
    let channels = match held {
        Some(channels) => channels,
        None => {
            let Some(buffer) = persist::get("brirBlobs", &id).await.opt() else { return };
            let all = Float32Array::new(&buffer.0);
            let mut at = 0;
            let channels: J = lengths.iter().map(|&n| {
                let part = all.slice(at, at + n as u32);
                at += n as u32;
                J::from(part)
            }).collect();
            BLOBS.with(|b| b.set(channels.0.unchecked_ref(), &JsValue::from_str(&id)));
            channels
        }
    };
    *snap.channels.borrow_mut() = Some(channels);
}

/// Only the current BRIR is read; older steps load theirs when undone to.
async fn load_history() -> Option<Snapshot> {
    let saved = persist::get("kv", "historyV1").await.opt()?;
    let stored: HashSet<String> = persist::keys("brirBlobs").await.into_iter().collect();
    let text = |v: &J| js_sys::JSON::stringify(&v.clone().or(J::object()).0).unwrap_or_else(|_| "{}".into());
    let mut prev_iem: Option<Rc<JsString>> = None;
    let mut read = |s: &J| -> Option<Snapshot> {
        let s = s.clone().opt()?;
        let blob = match s.get("brirBlobId").0.as_string() {
            None => None,
            Some(id) if stored.contains(&id) => Some((id, s.get("chLens").iter().map(|n| n.num() as usize).collect())),
            Some(_) => return None,
        };
        let j = s.get("j").or(J::object());
        let iem_obj = J::object();
        for key in IEM_KEYS {
            if j.has(key) {
                iem_obj.set(key, j.get(key));
            }
        }
        let iem_str = text(&iem_obj);
        let iem = match &prev_iem {
            Some(p) if **p == iem_str => p.clone(),
            _ => {
                let rc = Rc::new(iem_str);
                prev_iem = Some(rc.clone());
                rc
            }
        };
        let settings_obj = J::object();
        for key in SETTINGS {
            if j.has(key) {
                settings_obj.set(key, j.get(key));
            }
        }
        Some(Snapshot { settings: text(&settings_obj), iem, brir: text(&s.get("b")), channels: RefCell::default(), blob: RefCell::new(blob) })
    };
    let mut steps = |key: &str| saved.get(key).iter()
        .filter_map(|e| Some(Step { snap: read(&e.get("snap"))?, label: e.get("label").or("change".into()).text() }))
        .collect::<Vec<_>>();
    let (undo, redo) = (steps("undo"), steps("redo"));
    HISTORY.with_borrow_mut(|h| {
        h.undo = undo;
        h.redo = redo;
    });
    read(&saved.get("current"))
}

/// Bring back the last visit.
pub async fn restore() {
    let paused = Paused::new();
    RESTORING.set(true);
    toast::quiet(true);
    let settings = persist::read_settings();
    let current = load_history().await;
    persist::restore_slots(current.is_some()).await;
    if let Err(e) = persist::restore_uploads().await {
        warn("Uploads not restored:", &e);
    }
    persist::apply_settings(&settings);
    if let Some(current) = current {
        load_channels(&current).await;
        let raw = current.channels.borrow().clone();
        if let (Some(raw), Some(blob)) = (raw, current.blob_id()) {
            brir::load_kept(&raw, &blob).await;
        }
        apply(current).await;
    }
    persist::restore_listener(&settings.get("listener")).await;
    toast::quiet(false);
    set_last(Snapshot::take());
    RESTORING.set(false);
    drop(paused);
    sync_buttons();
}

/// Whether the element takes text, with an undo of its own.
fn takes_text(el: &J) -> bool {
    match el.str("tagName").as_str() {
        "TEXTAREA" => true,
        "INPUT" => !matches!(el.str("type").as_str(), "range" | "checkbox" | "radio" | "button" | "file" | "submit" | "reset" | "color" | "image" | "hidden"),
        _ => el.bool("isContentEditable"),
    }
}

pub fn init() {
    set_last(Snapshot::take());
    sync_buttons();
    id("undoBtn").on("click", |_| step(true));
    id("redoBtn").on("click", |_| step(false));
    let d = doc();
    d.on_capture("input", |_| bump());
    d.on_capture("change", |_| bump());
    d.on("keydown", |e| {
        let key = e.str("key").to_lowercase();
        let command = (e.bool("ctrlKey") || e.bool("metaKey")) && !e.bool("altKey");
        if !command || !(key == "z" || key == "y") || takes_text(&e.get("target")) {
            return;
        }
        if id("uiTabBtn-mushra").call("getAttribute", args!["aria-selected"]).text() == "true" {
            return;
        }
        e.call("preventDefault", &[]);
        step(key == "z" && !e.bool("shiftKey"));
    });
    d.on("visibilitychange", |_| {
        if doc().bool("hidden") {
            persist::save_settings();
            save_soon();
        }
    });
    win().on("beforeunload", |_| {
        persist::save_settings();
        spawn(save());
    });
    win().set("__undoBump", function(|_| {
        bump();
        DONE
    }));
}

/// Called by the consolidated 1 Hz tick in `live_island.rs`.
pub fn poll_tick() {
    poll();
}
