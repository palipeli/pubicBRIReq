//! Recorder worker: audio in, file out. The first message carries
//! `{format, file}` and the audio source, one of
//! - `stream`: the readable side of a `MediaStreamTrackProcessor`, i.e. the
//!   captured samples themselves, independent of any `AudioContext`;
//! - `port` and `rate`: blocks of planar f32 channels from the capture worklet
//!   (js/recorder-worklet.js), where that processor does not exist, then null.
//!
//! Both end when the page stops the track or the device disappears. The worker
//! reports `{frames, rate, bytes}` about once per second, then `{done, …}`,
//! with `error` if it stopped early.

use std::cell::RefCell;
use std::rc::Rc;

use js_sys::{Array, Float32Array, Function, Object, Promise, Reflect};
use wasm_bindgen::prelude::*;
use wasm_bindgen_futures::{spawn_local, JsFuture};
use web_sys::{
    DedicatedWorkerGlobalScope, FileSystemDirectoryHandle, FileSystemFileHandle, FileSystemGetFileOptions,
    FileSystemReadWriteOptions, FileSystemSyncAccessHandle, MessageEvent, MessagePort, ReadableStream,
    ReadableStreamDefaultReader,
};

use crate::encode::{encoder, Encoder};

/// Encoded bytes collected before a disk write.
const WRITE_BYTES: usize = 128 * 1024;

#[wasm_bindgen]
extern "C" {
    /// WebCodecs `AudioData` (behind web-sys' unstable flag).
    type AudioData;
    #[wasm_bindgen(method, getter, js_name = numberOfFrames)]
    fn frames(this: &AudioData) -> u32;
    #[wasm_bindgen(method, getter, js_name = numberOfChannels)]
    fn channels(this: &AudioData) -> u32;
    #[wasm_bindgen(method, getter, js_name = sampleRate)]
    fn rate(this: &AudioData) -> f32;
    #[wasm_bindgen(method, catch, js_name = copyTo)]
    fn copy_to(this: &AudioData, into: &mut [f32], options: &JsValue) -> Result<(), JsValue>;
    #[wasm_bindgen(method)]
    fn close(this: &AudioData);
}

fn get(object: &JsValue, key: &str) -> JsValue {
    Reflect::get(object, &key.into()).unwrap_or(JsValue::UNDEFINED)
}

fn object(fields: &[(&str, JsValue)]) -> Object {
    let object = Object::new();
    for (key, value) in fields {
        let _ = Reflect::set(&object, &(*key).into(), value);
    }
    object
}

fn message(e: &JsValue) -> String {
    let text = get(e, "message").as_string().filter(|m| !m.is_empty());
    text.or_else(|| e.as_string()).unwrap_or_else(|| "Unknown recorder error".into())
}

fn scope() -> DedicatedWorkerGlobalScope {
    js_sys::global().unchecked_into()
}

struct Disk {
    handle: FileSystemSyncAccessHandle,
    at: u64,
}

impl Disk {
    async fn create(name: &str) -> Result<Self, JsValue> {
        let root: FileSystemDirectoryHandle =
            JsFuture::from(scope().navigator().storage().get_directory()).await?.unchecked_into();
        let options = FileSystemGetFileOptions::new();
        options.set_create(true);
        let file: FileSystemFileHandle =
            JsFuture::from(root.get_file_handle_with_options(name, &options)).await?.unchecked_into();
        let handle: FileSystemSyncAccessHandle =
            JsFuture::from(file.create_sync_access_handle()).await?.unchecked_into();
        handle.truncate_with_u32(0)?;
        Ok(Self { handle, at: 0 })
    }

    fn write_at(&self, at: u64, bytes: &[u8]) -> Result<(), JsValue> {
        let options = FileSystemReadWriteOptions::new();
        options.set_at(at as f64);
        let written = self.handle.write_with_u8_array_and_options(bytes, &options)?;
        if written as usize != bytes.len() {
            return Err("The disk is full.".into());
        }
        Ok(())
    }

    fn append(&mut self, bytes: &mut Vec<u8>) -> Result<(), JsValue> {
        self.write_at(self.at, bytes)?;
        self.at += bytes.len() as u64;
        bytes.clear();
        Ok(())
    }
}

struct Recording {
    disk: Disk,
    format: String,
    /// Created by the first block, which tells the real rate and channels.
    encoder: Option<Box<dyn Encoder>>,
    rate: u32,
    audio: Vec<Vec<f32>>,
    out: Vec<u8>,
    frames: u64,
    reported: u64,
}

impl Recording {
    /// Encode `self.audio`, filled from the source.
    fn block(&mut self, rate: u32) -> Result<(), JsValue> {
        if self.encoder.is_none() {
            self.encoder = Some(encoder(&self.format, rate, self.audio.len())?);
            self.rate = rate;
        } else if rate != self.rate {
            return Err("The input's sample rate changed.".into());
        }
        let Some(encoder) = self.encoder.as_mut() else { return Ok(()) };
        encoder.push(&self.audio, &mut self.out)?;
        self.frames += self.audio[0].len() as u64;
        if self.out.len() >= WRITE_BYTES {
            self.disk.append(&mut self.out)?;
            // Keeps the file playable if the page goes away.
            self.write_head()?;
        }
        if self.frames - self.reported >= u64::from(self.rate) {
            self.reported = self.frames;
            let _ = scope().post_message(&self.report());
        }
        Ok(())
    }

    fn write_head(&self) -> Result<(), JsValue> {
        match self.encoder.as_ref().and_then(|e| e.head()) {
            Some(head) => self.disk.write_at(0, &head),
            None => Ok(()),
        }
    }

    fn report(&self) -> Object {
        object(&[
            ("frames", (self.frames as f64).into()),
            ("rate", self.rate.into()),
            ("bytes", ((self.disk.at + self.out.len() as u64) as f64).into()),
        ])
    }

    /// Complete the file with everything read so far.
    fn finish(&mut self) -> Result<(), JsValue> {
        let Some(encoder) = self.encoder.as_mut() else { return Ok(()) };
        encoder.finish(&mut self.out)?;
        self.disk.append(&mut self.out)?;
        self.write_head()?;
        self.disk.handle.flush()
    }

    /// The channel count is fixed by the first block; a device that changes it
    /// later has channels dropped or repeated.
    fn channels(&mut self, offered: usize) -> usize {
        if self.audio.is_empty() {
            self.audio = vec![Vec::new(); offered.clamp(1, 2)];
        }
        self.audio.len()
    }

    fn read_audio_data(&mut self, data: &AudioData) -> Result<(), JsValue> {
        let (frames, offered) = (data.frames() as usize, data.channels() as usize);
        for c in 0..self.channels(offered) {
            self.audio[c].resize(frames, 0.0);
            let options = object(&[
                ("planeIndex", (c.min(offered - 1) as u32).into()),
                ("format", "f32-planar".into()),
            ]);
            data.copy_to(&mut self.audio[c], &options)?;
        }
        self.block(data.rate() as u32)
    }

    fn read_planes(&mut self, planes: &Array, rate: u32) -> Result<(), JsValue> {
        let offered = planes.length();
        if offered == 0 {
            return Ok(());
        }
        for c in 0..self.channels(offered as usize) {
            let plane: Float32Array = planes.get((c as u32).min(offered - 1)).unchecked_into();
            self.audio[c].resize(plane.length() as usize, 0.0);
            plane.copy_to(&mut self.audio[c]);
        }
        self.block(rate)
    }

    async fn read_stream(&mut self, stream: ReadableStream) -> Result<(), JsValue> {
        let reader: ReadableStreamDefaultReader = stream.get_reader().unchecked_into();
        loop {
            let result = JsFuture::from(reader.read()).await?;
            if get(&result, "done").is_truthy() {
                return Ok(());
            }
            let data: AudioData = get(&result, "value").unchecked_into();
            let read = self.read_audio_data(&data);
            data.close();
            if read.is_err() {
                let _ = reader.cancel();
                return read;
            }
        }
    }
}

async fn record(job: &JsValue) -> Result<(Rc<RefCell<Recording>>, Result<(), JsValue>), JsValue> {
    let text = |key: &str| get(job, key).as_string().unwrap_or_default();
    let mut recording = Recording {
        disk: Disk::create(&text("file")).await?,
        format: text("format"),
        encoder: None,
        rate: 0,
        audio: Vec::new(),
        out: Vec::with_capacity(WRITE_BYTES + 16 * 1024),
        frames: 0,
        reported: 0,
    };
    let port = get(job, "port");
    if port.is_undefined() {
        let read = recording.read_stream(get(job, "stream").unchecked_into()).await;
        return Ok((Rc::new(RefCell::new(recording)), read));
    }
    let rate = get(job, "rate").as_f64().unwrap_or(0.0) as u32;
    let recording = Rc::new(RefCell::new(recording));
    let port: MessagePort = port.unchecked_into();
    let read = JsFuture::from(Promise::new(&mut |resolve: Function, reject: Function| {
        let recording = recording.clone();
        let on_block = Closure::<dyn FnMut(MessageEvent)>::new(move |event: MessageEvent| {
            let data = event.data();
            if data.is_null() {
                let _ = resolve.call0(&JsValue::NULL);
            } else if let Err(e) = recording.borrow_mut().read_planes(&data.unchecked_into(), rate) {
                let _ = reject.call1(&JsValue::NULL, &e);
            }
        });
        port.set_onmessage(Some(on_block.into_js_value().unchecked_ref()));
    }))
    .await;
    port.close();
    Ok((recording, read.map(|_| ())))
}

/// Runs one recording; the page terminates the worker afterwards.
#[wasm_bindgen]
pub fn start(job: JsValue) {
    spawn_local(async move {
        let (report, error) = match record(&job).await {
            Ok((recording, read)) => {
                let mut recording = recording.borrow_mut();
                let finished = recording.finish();
                // The page can only read the file once it is closed.
                recording.disk.handle.close();
                (recording.report(), read.and(finished).err())
            }
            Err(e) => (Object::new(), Some(e)),
        };
        let _ = Reflect::set(&report, &"done".into(), &true.into());
        if let Some(e) = error {
            let _ = Reflect::set(&report, &"error".into(), &message(&e).into());
        }
        let _ = scope().post_message(&report);
    });
}
