//! Track list in the Files drawer and its persistence. Playback itself stays
//! in `js/audio-controls.js`, which calls `onAudioTracksChanged` after every
//! change. The list (order, names, selection) is kept in localStorage; the
//! audio, far beyond localStorage's 5 MB, in the app's IndexedDB `files` store.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use js_sys::Array;
use serde_json::{json, Value};
use wasm_bindgen::{prelude::*, JsCast};
use wasm_bindgen_futures::{spawn_local, JsFuture};
use web_sys::{Document, Element, Window};

use crate::dom::{self, call_method, reflect_get, reflect_set};

const LIST_KEY: &str = "mybrirTracks";
/// The bundled test track: listed like the others, loaded from the server.
const TEMPLATE: &str = "template";
const TEMPLATE_NAME: &str = "20 - 看花.flac";
const TEMPLATE_SECONDS: f64 = 188.040000;
const TEMPLATE_URL: &str = "test_suite/20%20-%20%E7%9C%8B%E8%8A%B1.flac";

#[derive(Clone, PartialEq, Debug)]
struct Saved {
    id: String,
    name: String,
    /// 0 if unknown: shown without loading the audio.
    seconds: f64,
}

fn template() -> Saved {
    Saved { id: TEMPLATE.into(), name: TEMPLATE_NAME.into(), seconds: TEMPLATE_SECONDS }
}

/// The stored list and the index of the selected track. Never saved: the
/// bundled track alone.
fn parse(stored: Option<&str>) -> (Vec<Saved>, usize) {
    let Some(root) = stored.and_then(|s| serde_json::from_str::<Value>(s).ok()) else {
        return (vec![template()], 0);
    };
    let text = |t: &Value, key: &str| t[key].as_str().map(str::to_string);
    let track = |t: &Value| match text(t, "id")? {
        id if id == TEMPLATE => Some(template()),
        id => Some(Saved { id, name: text(t, "name")?, seconds: t["seconds"].as_f64().unwrap_or(0.0) }),
    };
    let tracks = root["tracks"]
        .as_array()
        .map(|list| list.iter().filter_map(track).collect())
        .unwrap_or_default();
    (tracks, root["active"].as_u64().unwrap_or(0) as usize)
}

fn to_json(tracks: &[Saved], active: usize) -> String {
    let tracks: Vec<Value> = tracks.iter().map(|t| json!({"id": t.id, "name": t.name, "seconds": t.seconds})).collect();
    json!({"active": active, "tracks": tracks}).to_string()
}

fn blob_key(id: &str) -> String {
    format!("track:{id}")
}

struct Tracks {
    window: Window,
    doc: Document,
    list: Element,
    /// Ids stored so far, to delete the audio of removed tracks.
    stored: RefCell<Vec<String>>,
    /// Nothing is written until the saved list is loaded.
    ready: Cell<bool>,
    saving: Cell<bool>,
    changed: Cell<bool>,
}

impl Tracks {
    fn call(&self, name: &str, args: &[JsValue]) -> Option<JsValue> {
        call_method(&dom::window_js(&self.window), name, args)
    }

    async fn wait(&self, name: &str, args: &[JsValue]) -> JsValue {
        match self.call(name, args).map(JsValue::dyn_into::<js_sys::Promise>) {
            Some(Ok(promise)) => JsFuture::from(promise).await.unwrap_or(JsValue::NULL),
            Some(Err(value)) => value,
            None => JsValue::NULL,
        }
    }

    fn engine(&self) -> JsValue {
        let bridge = reflect_get(&dom::window_js(&self.window), "__peqBridge");
        call_method(&bridge, "getAudioEngine", &[]).unwrap_or(JsValue::NULL)
    }

    fn tracks(&self) -> Vec<JsValue> {
        let tracks = reflect_get(&self.engine(), "tracks");
        if Array::is_array(&tracks) { Array::from(&tracks).to_vec() } else { Vec::new() }
    }

    fn active(&self) -> i32 {
        reflect_get(&self.engine(), "activeTrackIdx").as_f64().map_or(-1, |i| i as i32)
    }

    fn render(&self) -> Result<(), JsValue> {
        self.list.set_text_content(Some(""));
        let active = self.active();
        for (i, track) in self.tracks().iter().enumerate() {
            let name = dom::str_prop(track, "name");
            let row = self.doc.create_element("li")?;
            let select = self.doc.create_element("button")?;
            select.set_attribute("type", "button")?;
            select.set_attribute("data-track", &i.to_string())?;
            select.set_attribute("title", &name)?;
            if i as i32 == active {
                select.set_attribute("aria-current", "true")?;
            }
            select.set_text_content(Some(&name));
            let remove = self.doc.create_element("button")?;
            remove.set_attribute("type", "button")?;
            remove.set_attribute("data-track-remove", &i.to_string())?;
            remove.set_attribute("aria-label", &format!("Remove {name}"))?;
            remove.set_text_content(Some("×"));
            row.append_child(&select)?;
            row.append_child(&remove)?;
            self.list.append_child(&row)?;
        }
        Ok(())
    }

    fn changed(self: &Rc<Self>) {
        let _ = self.render();
        self.changed.set(true);
        if !self.ready.get() || self.saving.replace(true) {
            return;
        }
        let t = self.clone();
        spawn_local(async move {
            while t.changed.replace(false) {
                t.save().await;
            }
            t.saving.set(false);
        });
    }

    /// Store new audio, then the list, then delete the audio of removed tracks.
    async fn save(&self) {
        let mut failed = Vec::new();
        for track in self.tracks() {
            if !dom::str_prop(&track, "savedId").is_empty() || dom::bool_prop(&track, "unsaved") {
                continue;
            }
            let id = format!("{:.0}-{:.0}", js_sys::Date::now(), js_sys::Math::random() * 1e9);
            let key = JsValue::from_str(&blob_key(&id));
            self.wait("persistIdbPut", &["files".into(), key.clone(), reflect_get(&track, "file")]).await;
            // The store reports no errors (a full disk, for one).
            let keys = self.wait("persistIdbKeys", &["files".into()]).await;
            if Array::is_array(&keys) && Array::from(&keys).includes(&key, 0) {
                reflect_set(&track, "savedId", &id.as_str().into());
            } else {
                reflect_set(&track, "unsaved", &true.into());
                failed.push(dom::str_prop(&track, "name"));
            }
        }
        if !failed.is_empty() {
            let text = format!("Not enough storage to keep after a reload: {}", failed.join(", "));
            self.call("showToast", &[text.into(), "warn".into()]);
        }
        let (current, active) = (self.tracks(), self.active());
        let mut saved = Vec::new();
        let mut selected = 0;
        for (i, track) in current.iter().enumerate() {
            let id = dom::str_prop(track, "savedId");
            if id.is_empty() {
                continue;
            }
            if i as i32 == active {
                selected = saved.len();
            }
            saved.push(Saved {
                id,
                name: dom::str_prop(track, "name"),
                seconds: reflect_get(track, "seconds").as_f64().unwrap_or(0.0),
            });
        }
        if let Ok(Some(storage)) = self.window.local_storage() {
            let _ = storage.set_item(LIST_KEY, &to_json(&saved, selected));
        }
        let now: Vec<String> = saved.into_iter().map(|t| t.id).collect();
        for id in self.stored.replace(now.clone()) {
            if id != TEMPLATE && !now.contains(&id) {
                self.wait("persistIdbPut", &["files".into(), blob_key(&id).into(), JsValue::NULL]).await;
            }
        }
    }

    async fn load(&self, saved: &Saved) -> Option<JsValue> {
        if saved.id != TEMPLATE {
            let file = self.wait("persistIdbGet", &["files".into(), blob_key(&saved.id).into()]).await;
            return file.is_object().then_some(file);
        }
        // Its 22 MB are fetched when first played (`trackFile`).
        let file = js_sys::Object::new();
        for (key, value) in [("name", saved.name.as_str()), ("type", "audio/flac"), ("source", TEMPLATE_URL)] {
            reflect_set(&file, key, &value.into());
        }
        Some(file.into())
    }

    async fn restore(self: Rc<Self>) {
        let stored = self.window.local_storage().ok().flatten().and_then(|s| s.get_item(LIST_KEY).ok().flatten());
        let (saved, active) = parse(stored.as_deref());
        let (files, ids) = (Array::new(), Array::new());
        let mut selected = None;
        let mut missing = 0;
        for (i, track) in saved.iter().enumerate() {
            match self.load(track).await {
                Some(file) => {
                    if i == active {
                        selected = Some(files.length());
                    }
                    files.push(&file);
                    let known = js_sys::Object::new();
                    reflect_set(&known, "id", &track.id.as_str().into());
                    reflect_set(&known, "seconds", &track.seconds.into());
                    ids.push(&known);
                }
                None => missing += 1,
            }
        }
        self.stored.replace(saved.into_iter().map(|t| t.id).collect());
        // Tracks added by hand meanwhile come first and stay selected.
        let early = !self.tracks().is_empty();
        if files.length() > 0 {
            self.call("addAudioTrackFiles", &[files.into(), ids.into()]);
        }
        if let Some(i) = selected.filter(|i| *i > 0 && !early) {
            self.call("selectAudioTrack", &[i.into(), false.into()]);
        }
        if missing > 0 {
            let text = format!("{missing} saved track(s) are no longer in the browser's storage.");
            self.call("showToast", &[text.into(), "warn".into()]);
        }
        self.ready.set(true);
        self.changed();
    }
}

pub fn init(window: &Window) {
    let Some(doc) = window.document() else { return };
    let Some(list) = dom::by_id(&doc, "trackList") else { return };
    let tracks = Rc::new(Tracks {
        window: window.clone(),
        doc: doc.clone(),
        list,
        stored: RefCell::default(),
        ready: Cell::new(false),
        saving: Cell::new(false),
        changed: Cell::new(false),
    });
    let t = tracks.clone();
    let on_change = Closure::<dyn FnMut()>::new(move || t.changed());
    reflect_set(&dom::window_js(window), "onAudioTracksChanged", &on_change.into_js_value());
    let t = tracks.clone();
    dom::on_event(&tracks.list.clone().into(), "click", move |ev| {
        let Ok(target) = reflect_get(&ev, "target").dyn_into::<Element>() else { return };
        for (attribute, function) in [("data-track", "selectAudioTrack"), ("data-track-remove", "removeAudioTrack")] {
            if let Ok(i) = dom::attr(&target, attribute).parse::<u32>() {
                t.call(function, &[i.into()]);
            }
        }
    });
    if let Some(input) = dom::by_id(&doc, "trackListInput") {
        let (t, input) = (tracks.clone(), dom::js_value_of(&input));
        dom::on_simple(&input.clone(), "change", move || {
            t.call("addAudioTrackFiles", &[reflect_get(&input, "files")]);
            reflect_set(&input, "value", &"".into());
        });
    }
    spawn_local(tracks.restore());
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stored_list() {
        let track = |id: &str, name: &str| Saved { id: id.into(), name: name.into(), seconds: 1.5 };
        let tracks = vec![track("1", "a \"b\".flac"), template()];
        assert_eq!(parse(Some(&to_json(&tracks, 1))), (tracks, 1));
        // Emptied by the user: stays empty. Never saved or damaged: the default.
        assert_eq!(parse(Some(&to_json(&[], 0))), (vec![], 0));
        assert_eq!(parse(None), (vec![template()], 0));
        assert_eq!(parse(Some("{")).0.len(), 1);
    }
}
