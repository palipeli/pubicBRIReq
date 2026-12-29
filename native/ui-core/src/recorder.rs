//! Live tab recorder controls. Recording runs in its own worker
//! (native/recorder), created when it starts and terminated when the file is
//! complete; between recordings only the button's listeners exist. It reads
//! its own copy of the input track, so it gets the samples before gain and
//! DSP, and restarts of the live chain do not interrupt it. Of the Spatial
//! player it gets the blocks its worker rendered, before volume, EQ and
//! effects; the page and the audio thread do not touch them.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use js_sys::{Array, Object};
use wasm_bindgen::{prelude::*, JsCast};
use wasm_bindgen_futures::{spawn_local, JsFuture};
use web_sys::{Document, Element, Window};

use crate::dom::{self, call_method, reflect_get, reflect_set};
use crate::spatial;

const SOURCE_KEY: &str = "mybrirRecordSource";
const FORMAT_KEY: &str = "mybrirRecordFormat";
/// Download name of the recording on disk; also there after a crash.
const NAME_KEY: &str = "mybrirRecording";
/// Name in the origin's private file system; the next recording replaces it.
const FILE: &str = "recording";
/// Captured blocks (10 ms each) the browser may hold while the worker is busy.
const QUEUE_BLOCKS: f64 = 1000.0;
/// The Spatial player must have ended its recording by then.
const END_MS: i32 = 5000;

struct Session {
    worker: JsValue,
    /// Null for the Spatial player.
    track: JsValue,
    /// The last report.
    last: JsValue,
    /// Capture context, node, and source, without `MediaStreamTrackProcessor` only.
    capture: Option<(JsValue, JsValue, JsValue)>,
    name: String,
    _on_message: Closure<dyn FnMut(JsValue)>,
}

struct Recorder {
    window: Window,
    doc: Document,
    button: Element,
    source: Element,
    format: Element,
    save: Element,
    status: Element,
    session: RefCell<Option<Session>>,
    busy: Cell<bool>,
}

fn error_text(e: &JsValue) -> String {
    let message = dom::str_prop(e, "message");
    if message.is_empty() {
        e.as_string().unwrap_or_else(|| "unknown error".into())
    } else {
        message
    }
}

fn construct(window: &Window, name: &str, args: &[JsValue]) -> Result<JsValue, JsValue> {
    let class = reflect_get(&dom::window_js(window), name);
    let class: js_sys::Function = class.dyn_into().map_err(|_| JsValue::from_str(&format!("{name} is not supported")))?;
    js_sys::Reflect::construct(&class, &args.iter().collect::<Array>())
}

fn object(fields: &[(&str, JsValue)]) -> JsValue {
    let object: JsValue = Object::new().into();
    for (key, value) in fields {
        reflect_set(&object, key, value);
    }
    object
}

/// Call a method that returns a promise and wait for it.
async fn wait(target: &JsValue, method: &str, args: &[JsValue]) -> Result<JsValue, JsValue> {
    match call_method(target, method, args).map(JsValue::dyn_into::<js_sys::Promise>) {
        Some(Ok(promise)) => JsFuture::from(promise).await,
        _ => Err(format!("{method} is not available").into()),
    }
}

/// "1:02:03" or "2:03".
fn clock(seconds: u64) -> String {
    let (h, m, s) = (seconds / 3600, seconds / 60 % 60, seconds % 60);
    if h > 0 {
        format!("{h}:{m:02}:{s:02}")
    } else {
        format!("{m}:{s:02}")
    }
}

fn status_line(frames: f64, rate: f64, bytes: f64) -> String {
    let seconds = if rate > 0.0 { frames / rate } else { 0.0 };
    format!("{} · {:.1} MB · {} kHz", clock(seconds as u64), bytes / 1e6, rate / 1000.0)
}

/// File extension of a format id such as "flac:24".
fn extension(format: &str) -> &str {
    format.split_once(':').map_or(format, |(codec, _)| codec)
}

fn file_name(format: &str) -> String {
    let d = js_sys::Date::new_0();
    format!(
        "Recording {}-{:02}-{:02} {:02}.{:02}.{:02}.{}",
        d.get_full_year(),
        d.get_month() + 1,
        d.get_date(),
        d.get_hours(),
        d.get_minutes(),
        d.get_seconds(),
        extension(format)
    )
}

impl Recorder {
    fn toast(&self, message: &str, kind: &str) {
        let _ = call_method(&dom::window_js(&self.window), "showToast", &[message.into(), kind.into()]);
    }

    fn stored(&self, key: &str) -> Option<String> {
        self.window.local_storage().ok().flatten()?.get_item(key).ok().flatten()
    }

    fn store(&self, key: &str, value: &str) {
        if let Ok(Some(storage)) = self.window.local_storage() {
            let _ = storage.set_item(key, value);
        }
    }

    fn bridge(&self, method: &str) -> JsValue {
        let bridge = reflect_get(&dom::window_js(&self.window), "__peqBridge");
        call_method(&bridge, method, &[]).unwrap_or(JsValue::UNDEFINED)
    }

    fn value_of(&self, id: &str) -> String {
        dom::by_id(&self.doc, id).map(|e| dom::str_prop(&e.into(), "value")).unwrap_or_default()
    }

    fn sync(&self) {
        let on = self.session.borrow().is_some();
        self.button.set_text_content(Some(if on { "Stop recording" } else { "Record" }));
        let _ = self.button.set_attribute("aria-pressed", if on { "true" } else { "false" });
        reflect_set(&self.button.clone().into(), "disabled", &self.busy.get().into());
        for select in [&self.format, &self.source] {
            reflect_set(select, "disabled", &(on || self.busy.get()).into());
        }
        let _ = self
            .save
            .class_list()
            .toggle_with_force("hidden", on || self.stored(NAME_KEY).is_none());
        // The rail's Live dot; not while starting or saving.
        let recording = on && !self.busy.get();
        let _ = call_method(&dom::window_js(&self.window), "setLiveRecording", &[recording.into()]);
    }

    /// A copy of the live input's track, or the selected input opened for this.
    async fn open_track(&self) -> Result<JsValue, JsValue> {
        let live = self.bridge("getLiveState");
        let stream = if dom::bool_prop(&live, "active") {
            reflect_get(&live, "stream")
        } else {
            let rate = self.value_of("liveCtxSampleRateSelect").parse().unwrap_or(48_000.0);
            let constraints = call_method(
                &dom::window_js(&self.window),
                "appLiveGumConstraints",
                &[self.value_of("liveInputSelect").into(), JsValue::from_f64(rate)],
            )
            .filter(JsValue::is_object)
            .ok_or("the app core is not loaded")?;
            let devices = reflect_get(&dom::reflect_get(&dom::window_js(&self.window), "navigator"), "mediaDevices");
            wait(&devices, "getUserMedia", &[object(&[("audio", constraints)])]).await?
        };
        let tracks = call_method(&stream, "getAudioTracks", &[]).unwrap_or(JsValue::NULL);
        let track = reflect_get(&tracks, "0");
        if !track.is_object() {
            return Err("the input has no audio".into());
        }
        if dom::bool_prop(&live, "active") {
            return call_method(&track, "clone", &[]).ok_or_else(|| "the input cannot be copied".into());
        }
        Ok(track)
    }

    /// Hand the track to the worker: as captured where the browser allows it,
    /// else through a worklet in an audio context of its own.
    async fn connect(&self, worker: &JsValue, track: &JsValue, format: &str, version: &str) -> Result<Option<(JsValue, JsValue, JsValue)>, JsValue> {
        if track.is_null() {
            let (port, rate) = spatial::start_tape()?;
            let job = object(&[("format", format.into()), ("file", FILE.into()), ("port", port.clone()), ("rate", rate.into())]);
            return match call_method(worker, "postMessage", &[job, Array::of1(&port).into()]) {
                Some(_) => Ok(None),
                None => {
                    spatial::end_tape();
                    Err("the recorder did not start".into())
                }
            };
        }
        let mut job = vec![("format", format.into()), ("file", FILE.into())];
        let post = |job: &[(&str, JsValue)], transfer: JsValue| {
            call_method(worker, "postMessage", &[object(job), Array::of1(&transfer).into()])
                .map(|_| ())
                .ok_or_else(|| JsValue::from_str("the recorder did not start"))
        };
        if reflect_get(&dom::window_js(&self.window), "MediaStreamTrackProcessor").is_function() {
            let options = object(&[("track", track.clone()), ("maxBufferSize", QUEUE_BLOCKS.into())]);
            let stream = reflect_get(&construct(&self.window, "MediaStreamTrackProcessor", &[options])?, "readable");
            job.push(("stream", stream.clone()));
            post(&job, stream)?;
            return Ok(None);
        }
        let settings = call_method(track, "getSettings", &[]).unwrap_or(JsValue::NULL);
        let rate = reflect_get(&settings, "sampleRate");
        let options = if rate.is_undefined() { object(&[]) } else { object(&[("sampleRate", rate)]) };
        let ctx = construct(&self.window, "AudioContext", &[options])?;
        let node = async {
            let module = format!("js/worklet.js?v={version}");
            wait(&reflect_get(&ctx, "audioWorklet"), "addModule", &[module.into()]).await?;
            let options = object(&[("numberOfOutputs", 0.into())]);
            let node = construct(&self.window, "AudioWorkletNode", &[ctx.clone(), "recorder-capture".into(), options])?;
            let channel = construct(&self.window, "MessageChannel", &[])?;
            let port = reflect_get(&channel, "port1");
            job.push(("port", port.clone()));
            job.push(("rate", reflect_get(&ctx, "sampleRate")));
            post(&job, port)?;
            let out = reflect_get(&channel, "port2");
            let _ = call_method(&reflect_get(&node, "port"), "postMessage", &[out.clone(), Array::of1(&out).into()]);
            let stream = construct(&self.window, "MediaStream", &[Array::of1(track).into()])?;
            let source = call_method(&ctx, "createMediaStreamSource", &[stream]).ok_or("the input cannot be read")?;
            let _ = call_method(&source, "connect", &[node.clone()]);
            wait(&ctx, "resume", &[]).await?;
            Ok((node, source))
        }
        .await;
        match node {
            Ok((node, source)) => Ok(Some((ctx, node, source))),
            Err(e) => {
                let _ = call_method(&ctx, "close", &[]);
                Err(e)
            }
        }
    }

    async fn start(self: &Rc<Self>) -> Result<(), JsValue> {
        let format = dom::str_prop(&self.format.clone().into(), "value");
        let version = self.bridge("getAssetVersion").as_string().unwrap_or_default();
        let spatial = self.from_spatial();
        let track = if spatial { JsValue::NULL } else { self.open_track().await? };
        let stop_track = || {
            let _ = call_method(&track, "stop", &[]);
        };
        let worker = construct(&self.window, "Worker", &[format!("js/worker.js?v={version}").into(), object(&[("name", "recorder".into())])])
            .inspect_err(|_| stop_track())?;
        let r = self.clone();
        let on_message = Closure::<dyn FnMut(JsValue)>::new(move |event: JsValue| {
            if dom::str_prop(&event, "type") == "error" {
                let error = error_text(&event);
                r.finished(object(&[("error", error.into())]));
                return;
            }
            let data = reflect_get(&event, "data");
            if dom::bool_prop(&data, "done") {
                r.finished(data);
            } else {
                r.progress(&data);
            }
        });
        reflect_set(&worker, "onmessage", on_message.as_ref());
        reflect_set(&worker, "onerror", on_message.as_ref());
        // Set first: the worker may report before `connect` returns.
        self.session.replace(Some(Session {
            worker: worker.clone(),
            track: track.clone(),
            last: JsValue::NULL,
            capture: None,
            name: file_name(&format),
            _on_message: on_message,
        }));
        let capture = match self.connect(&worker, &track, &format, &version).await {
            Ok(capture) => capture,
            Err(e) => {
                stop_track();
                let _ = call_method(&worker, "terminate", &[]);
                self.session.replace(None);
                return Err(e);
            }
        };
        if let Some((_, node, _)) = &capture {
            // The worklet cannot see the device disappear.
            let port = reflect_get(node, "port");
            let end = Closure::once_into_js(move || {
                let _ = call_method(&port, "postMessage", &[JsValue::NULL]);
            });
            reflect_set(&track, "onended", &end);
        }
        match self.session.borrow_mut().as_mut() {
            Some(session) => session.capture = capture,
            // Failed meanwhile; `finished` has reported it.
            None if spatial => spatial::end_tape(),
            None => {
                if let Some((ctx, node, source)) = capture {
                    let _ = call_method(&source, "disconnect", &[]);
                    let _ = call_method(&node, "disconnect", &[]);
                    reflect_set(&reflect_get(&node, "port"), "onmessage", &JsValue::NULL);
                    let _ = call_method(&ctx, "close", &[]);
                }
            }
        }
        Ok(())
    }

    /// End the input; the worker then completes the file and reports `done`.
    fn stop(self: &Rc<Self>) {
        if let Some(session) = self.session.borrow().as_ref() {
            if session.track.is_null() {
                spatial::end_tape();
                let (r, worker) = (self.clone(), session.worker.clone());
                dom::set_timeout(&self.window, END_MS, move || r.give_up(&worker));
            }
            if let Some((_, node, _)) = &session.capture {
                let _ = call_method(&reflect_get(node, "port"), "postMessage", &[JsValue::NULL]);
            }
            let _ = call_method(&session.track, "stop", &[]);
        }
        self.busy.set(true);
        self.status.set_text_content(Some("Saving…"));
        self.sync();
    }

    /// The player's worker died and never ended the recording: keep what is on
    /// disk.
    fn give_up(self: &Rc<Self>, worker: &JsValue) {
        let last = match self.session.borrow().as_ref() {
            Some(session) if session.worker == *worker => session.last.clone(),
            _ => return,
        };
        let data = if last.is_object() { last } else { object(&[]) };
        reflect_set(&data, "error", &"the Spatial player did not finish it; the end may be missing".into());
        self.finished(data);
    }

    fn from_spatial(&self) -> bool {
        dom::str_prop(&self.source, "value") == "spatial"
    }

    fn progress(&self, data: &JsValue) {
        if let Some(session) = self.session.borrow_mut().as_mut() {
            self.store(NAME_KEY, &session.name);
            session.last = data.clone();
        }
        if !self.busy.get() {
            self.status.set_text_content(Some(&self.line(data)));
        }
    }

    fn line(&self, data: &JsValue) -> String {
        let number = |key: &str| reflect_get(data, key).as_f64().unwrap_or(0.0);
        status_line(number("frames"), number("rate"), number("bytes"))
    }

    /// Release everything the recording used, then offer the file.
    fn finished(self: &Rc<Self>, data: JsValue) {
        let r = self.clone();
        // Not inside the worker's callback, which this drops.
        spawn_local(async move {
            let Some(session) = r.session.take() else { return };
            reflect_set(&session.track, "onended", &JsValue::NULL);
            let _ = call_method(&session.track, "stop", &[]);
            reflect_set(&session.worker, "onmessage", &JsValue::NULL);
            reflect_set(&session.worker, "onerror", &JsValue::NULL);
            let _ = call_method(&session.worker, "terminate", &[]);
            if session.track.is_null() {
                spatial::end_tape();
            }
            if let Some((ctx, node, source)) = &session.capture {
                let _ = call_method(source, "disconnect", &[]);
                let _ = call_method(node, "disconnect", &[]);
                reflect_set(&reflect_get(node, "port"), "onmessage", &JsValue::NULL);
                let _ = wait(ctx, "close", &[]).await;
            }
            let recorded = reflect_get(&data, "frames").as_f64().unwrap_or(0.0) > 0.0;
            let error = dom::str_prop(&data, "error");
            if recorded {
                r.store(NAME_KEY, &session.name);
                r.status.set_text_content(Some(&format!("{} · {}", session.name, r.line(&data))));
                r.save_file().await;
            } else {
                r.status.set_text_content(Some("Nothing recorded"));
            }
            if !error.is_empty() {
                r.toast(&format!("Recording stopped: {error}"), "error");
            } else if recorded {
                r.toast(&format!("Recorded {}", session.name), "success");
            }
            r.busy.set(false);
            r.sync();
        });
    }

    /// Download the recording on disk.
    async fn save_file(&self) {
        let Some(name) = self.stored(NAME_KEY) else { return };
        let window = dom::window_js(&self.window);
        let file = async {
            let storage = reflect_get(&reflect_get(&window, "navigator"), "storage");
            let root = wait(&storage, "getDirectory", &[]).await?;
            let handle = wait(&root, "getFileHandle", &[FILE.into()]).await?;
            wait(&handle, "getFile", &[]).await
        };
        let urls = reflect_get(&window, "URL");
        let url = match file.await {
            Ok(file) => call_method(&urls, "createObjectURL", &[file]),
            Err(e) => {
                self.toast(&format!("The recording cannot be read: {}", error_text(&e)), "error");
                return;
            }
        };
        let (Some(url), Ok(link)) = (url, self.doc.create_element("a")) else { return };
        let _ = link.set_attribute("href", &url.as_string().unwrap_or_default());
        let _ = link.set_attribute("download", &name);
        let _ = call_method(&link.into(), "click", &[]);
        dom::set_timeout(&self.window, 60_000, move || {
            let _ = call_method(&urls, "revokeObjectURL", &[url.clone()]);
        });
    }

    fn toggle(self: &Rc<Self>) {
        if self.busy.get() {
            return;
        }
        if self.session.borrow().is_some() {
            self.stop();
            return;
        }
        self.busy.set(true);
        self.status.set_text_content(Some("Starting…"));
        self.sync();
        let r = self.clone();
        spawn_local(async move {
            if let Err(e) = r.start().await {
                r.status.set_text_content(Some("Not recording"));
                r.toast(&format!("Recording failed: {}", error_text(&e)), "error");
            } else if r.from_spatial() && r.session.borrow().is_some() {
                r.status.set_text_content(Some("Ready: records while the Spatial player plays"));
            }
            r.busy.set(false);
            r.sync();
        });
    }
}

pub fn init(window: &Window) {
    let Some(doc) = window.document() else { return };
    let id = |i: &str| dom::by_id(&doc, i);
    let (Some(button), Some(source), Some(format), Some(save), Some(status)) =
        (id("recToggleBtn"), id("recSourceSelect"), id("recFormatSelect"), id("recSaveBtn"), id("recStatus"))
    else {
        return;
    };
    let recorder = Rc::new(Recorder {
        window: window.clone(),
        doc: doc.clone(),
        button,
        source,
        format,
        save,
        status,
        session: RefCell::new(None),
        busy: Cell::new(false),
    });
    for (select, key) in [(&recorder.format, FORMAT_KEY), (&recorder.source, SOURCE_KEY)] {
        if let Some(saved) = recorder.stored(key) {
            if let Ok(Some(_)) = select.query_selector(&format!("option[value=\"{saved}\"]")) {
                reflect_set(select, "value", &saved.into());
            }
        }
        let (r, s) = (recorder.clone(), select.clone());
        dom::on_simple(select, "change", move || r.store(key, &dom::str_prop(&s, "value")));
    }
    let r = recorder.clone();
    dom::on_simple(&recorder.button.clone().into(), "click", move || r.toggle());
    let r = recorder.clone();
    dom::on_simple(&recorder.save.clone().into(), "click", move || {
        let r = r.clone();
        spawn_local(async move { r.save_file().await });
    });
    recorder.sync();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn labels() {
        assert_eq!(clock(63), "1:03");
        assert_eq!(clock(3723), "1:02:03");
        assert_eq!(status_line(96_000.0, 48_000.0, 1_440_000.0), "0:02 · 1.4 MB · 48 kHz");
        assert_eq!(status_line(0.0, 0.0, 0.0), "0:00 · 0.0 MB · 0 kHz");
        assert_eq!(extension("flac:24"), "flac");
    }
}
