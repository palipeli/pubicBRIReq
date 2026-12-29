//! The worker. The page sends commands (`{cmd, …}`), the audio worklet hands
//! back finished blocks over a port of its own; every returned block is refilled
//! and sent again, so rendering runs exactly as fast as playback and stops with
//! it. The page hears `{frames}`, the moments of the block that starts, while
//! playing (only the position when the player is not on screen), and `{opened}`,
//! `{probe}`, `{stats}`, `{ended}` and `{error}`. While the player is recorded, the blocks that were heard also
//! go to the recorder's worker, then null, and the page hears `{taped}`.

use std::cell::RefCell;
use std::collections::{HashMap, VecDeque};
use std::ops::Range;

use js_sys::{Array, BigInt, Float32Array, Float64Array, Function, Object, Reflect, Uint8Array, WebAssembly};
use wasm_bindgen::prelude::*;
use wasm_bindgen_futures::{spawn_local, JsFuture};
use web_sys::{DedicatedWorkerGlobalScope, File, FileReaderSync, MessageEvent, MessagePort};

use crate::fold::Fold;
use crate::layouts;
use crate::media::{self, Media, Source};
use crate::player::{Decoder, Frame, Player, BLOCK, FRAMES};
use crate::tape::Tape;

/// Blocks in circulation: one is heard, and the other is ready 171 ms ahead.
const BLOCKS: usize = 2;
/// Bytes read at once while playing.
const READ: u64 = 256 * 1024;
/// Without the player on screen, only every so many blocks report a position.
const HIDDEN_BLOCKS: u32 = 3;
const NONE: u32 = u32::MAX;

fn get(object: &JsValue, key: &str) -> JsValue {
    Reflect::get(object, &key.into()).unwrap_or(JsValue::UNDEFINED)
}

fn number(object: &JsValue, key: &str) -> f64 {
    get(object, key).as_f64().unwrap_or(0.0)
}

fn object<const N: usize>(fields: [(&str, JsValue); N]) -> Object {
    let object = Object::new();
    for (key, value) in fields {
        let _ = Reflect::set(&object, &key.into(), &value);
    }
    object
}

fn text(e: &JsValue) -> String {
    let message = get(e, "message").as_string().filter(|m| !m.is_empty());
    message.or_else(|| e.as_string()).unwrap_or_else(|| "Unknown error".into())
}

fn scope() -> DedicatedWorkerGlobalScope {
    js_sys::global().unchecked_into()
}

fn post(message: &JsValue) {
    let _ = scope().post_message(message);
}

struct Disk {
    file: File,
    reader: FileReaderSync,
    /// The last piece read, and where it starts.
    start: u64,
    piece: Vec<u8>,
}

impl Disk {
    fn new(file: File) -> Result<Self, JsValue> {
        Ok(Self { file, reader: FileReaderSync::new()?, start: 0, piece: Vec::new() })
    }

    fn unit(&mut self, (at, size): (u64, u32)) -> Result<&[u8], String> {
        let end = at + u64::from(size);
        if at < self.start || end > self.start + self.piece.len() as u64 {
            self.piece = self.read(at..end.max(at + READ))?;
            self.start = at;
        }
        self.piece.get((at - self.start) as usize..(end - self.start) as usize).ok_or("The file is cut off.".into())
    }
}

impl Source for Disk {
    fn len(&self) -> u64 {
        self.file.size() as u64
    }

    fn read(&mut self, at: Range<u64>) -> Result<Vec<u8>, String> {
        let end = at.end.min(Source::len(self));
        let slice = self.file.slice_with_f64_and_f64(at.start as f64, end as f64);
        let bytes = slice.and_then(|s| self.reader.read_as_array_buffer(&s));
        bytes.map(|b| Uint8Array::new(&b).to_vec()).map_err(|e| format!("The file cannot be read: {}", text(&e)))
    }
}

/// OpenJOC, a WASM instance of its own with a plain C interface.
struct OpenJoc {
    exports: JsValue,
    functions: RefCell<HashMap<&'static str, Function>>,
    disk: Disk,
    units: Vec<(u64, u32)>,
    handle: JsValue,
    first: bool,
    slots: Vec<usize>,
    push: Function,
    receive: Function,
    consume: Function,
    memory: WebAssembly::Memory,
}

/// Universe slots of the decoder's channels, by its layout code.
fn slots(layout: u32) -> Option<Vec<usize>> {
    layouts::by_code(layout).map(|l| l.channels.iter().map(|&u| u as usize).collect())
}

impl OpenJoc {
    /// `config`: dialnorm, layout, DRC, boost, cut, validation, OAMD trim.
    fn new(exports: JsValue, disk: Disk, units: Vec<(u64, u32)>, config: &Array) -> Result<Self, JsValue> {
        let function = |name: &str| get(&exports, name).dyn_into::<Function>();
        let layout = config.get(1).as_f64().unwrap_or(-1.0) as u32;
        let handle = function("openjoc_wasm_decoder_create_with_speaker_config")?.apply(&JsValue::NULL, config)?;
        if !handle.is_truthy() {
            return Err("The decoder refused these settings.".into());
        }
        Ok(Self {
            slots: slots(layout).ok_or("Unknown speaker layout.")?,
            push: function("openjoc_wasm_decoder_push_packet")?,
            receive: function("openjoc_wasm_decoder_receive_pcm")?,
            consume: function("openjoc_wasm_decoder_consume_pcm")?,
            memory: get(&exports, "memory").unchecked_into(),
            exports,
            functions: RefCell::default(),
            disk,
            units,
            handle,
            first: true,
        })
    }

    fn function(&self, name: &'static str, prefix: &str) -> Option<Function> {
        if let Some(known) = self.functions.borrow().get(name) {
            return Some(known.clone());
        }
        let function: Function = get(&self.exports, &format!("{prefix}{name}")).dyn_into().ok()?;
        self.functions.borrow_mut().insert(name, function.clone());
        Some(function)
    }

    /// Call `openjoc_wasm_decoder_<name>(handle)`.
    fn call(&self, name: &'static str) -> JsValue {
        let function = self.function(name, "openjoc_wasm_decoder_");
        function.and_then(|f| f.call1(&JsValue::NULL, &self.handle).ok()).unwrap_or(JsValue::UNDEFINED)
    }

    fn value(&self, name: &'static str) -> f64 {
        self.call(name).as_f64().unwrap_or(0.0)
    }

    fn string(&self, pointer: &'static str, length: &'static str) -> String {
        let bytes = self.view(pointer, length, |b, p, n| {
            Uint8Array::new_with_byte_offset_and_length(b, p, n).to_vec()
        });
        String::from_utf8_lossy(&bytes.unwrap_or_default()).into_owned()
    }

    fn view<T>(&self, pointer: &'static str, length: &'static str, read: impl Fn(&JsValue, u32, u32) -> T) -> Option<T> {
        let (pointer, length) = (self.value(pointer) as u32, self.value(length) as u32);
        (pointer > 0 && length > 0).then(|| read(&self.memory.buffer(), pointer, length))
    }

    fn error(&self) -> String {
        let detail = self.string("error_ptr", "error_len");
        if detail.is_empty() { "The decoder stopped.".into() } else { detail }
    }

    fn drain(&self, pcm: &mut Vec<f32>) -> Result<(), String> {
        loop {
            match self.receive.call1(&JsValue::NULL, &self.handle).ok().and_then(|v| v.as_f64()) {
                Some(1.0) => {}
                Some(0.0) => return Ok(()),
                _ => return Err(self.error()),
            }
            if self.value("channel_count") as usize != self.slots.len() {
                return Err("The decoder changed its speaker layout.".into());
            }
            let from = pcm.len();
            let view = self.view("pcm_ptr", "pcm_len", |b, p, n| Float32Array::new_with_byte_offset_and_length(b, p, n));
            if let Some(view) = view {
                pcm.resize(from + view.length() as usize, 0.0);
                view.copy_to(&mut pcm[from..]);
            }
            let _ = self.consume.call1(&JsValue::NULL, &self.handle);
        }
    }

    fn stats(&self) -> Object {
        let stats = Object::new();
        for name in [
            "downmix_index", "object_count", "complexity_index", "latency_samples", "decoded_access_units",
            "decode_mean_ms", "decode_p95_ms", "decode_max_ms", "render_mean_ms", "render_p95_ms", "render_max_ms",
            "total_mean_ms", "total_p95_ms", "total_max_ms", "realtime_factor",
        ] {
            let _ = Reflect::set(&stats, &name.into(), &self.value(name).into());
        }
        let _ = Reflect::set(&stats, &"profile".into(), &self.string("profile_ptr", "profile_len").into());
        stats
    }
}

impl Drop for OpenJoc {
    fn drop(&mut self) {
        self.call("destroy");
    }
}

impl Decoder for OpenJoc {
    fn reset(&mut self) -> Result<(), String> {
        self.call("reset");
        self.call("enable_object_positions");
        self.call("clear_object_positions");
        self.first = true;
        Ok(())
    }

    fn unit(&mut self, index: usize, pcm: &mut Vec<f32>) -> Result<(), String> {
        let alloc = self.function("alloc", "openjoc_wasm_");
        let bytes = self.disk.unit(self.units[index])?;
        let size: JsValue = (bytes.len() as u32).into();
        let pointer = alloc.and_then(|f| f.call1(&JsValue::NULL, &size).ok()).unwrap_or(JsValue::NULL);
        let Some(at) = pointer.as_f64().filter(|&p| p > 0.0) else { return Err("The decoder is out of memory.".into()) };
        Uint8Array::new_with_byte_offset_and_length(&self.memory.buffer(), at as u32, bytes.len() as u32).copy_from(bytes);
        // No timestamp; a discontinuity with preroll at the start.
        let arguments = Array::of5(
            &self.handle, &pointer, &size, &BigInt::from(i64::MIN), &(if self.first { 3 } else { 0 }).into(),
        );
        self.first = false;
        let status = self.push.apply(&JsValue::NULL, &arguments).map_err(|e| text(&e))?;
        if let Some(dealloc) = self.function("dealloc", "openjoc_wasm_") {
            let _ = dealloc.call2(&JsValue::NULL, &pointer, &size);
        }
        if status.as_f64() == Some(-1.0) {
            return Err(self.error());
        }
        self.drain(pcm)
    }

    fn flush(&mut self, pcm: &mut Vec<f32>) -> Result<(), String> {
        // Hands out at most a few frames per call, then says end of stream (3).
        for _ in 0..64 {
            let status = self.value("flush");
            if status == -1.0 {
                return Err(self.error());
            }
            self.drain(pcm)?;
            if status == 3.0 {
                break;
            }
        }
        Ok(())
    }

    fn positions(&mut self, records: &mut Vec<f64>) {
        let view = self.view("object_positions_ptr", "object_positions_len", |b, p, n| {
            Float64Array::new_with_byte_offset_and_length(b, p, n)
        });
        if let Some(view) = view {
            records.resize(view.length() as usize, 0.0);
            view.copy_to(records);
            self.call("clear_object_positions");
        }
    }

    fn latency(&self) -> u64 {
        // Known once the first unit is decoded; the same for every JOC stream.
        match self.value("latency_samples") as u32 {
            0 | NONE => 609,
            n => u64::from(n),
        }
    }

    fn slots(&self) -> &[usize] {
        &self.slots
    }
}

#[derive(Default)]
struct Worker {
    exports: Option<JsValue>,
    port: Option<MessagePort>,
    player: Option<Player<OpenJoc>>,
    rate: u32,
    /// OpenJOC layout code of the open track.
    layout: u32,
    free: Vec<Float32Array>,
    /// What each block with the audio thread shows, by seek.
    sent: VecDeque<(u32, [Frame; FRAMES])>,
    epoch: u32,
    /// Counts `open` commands: a slow start must not replace a later one.
    opens: u32,
    ended: bool,
    visible: bool,
    unshown: u32,
    scratch: [Vec<f32>; 2],
    /// A recording: its port, its sample rate and what is yet to be sent.
    tape: Option<(MessagePort, u32, Tape)>,
}

/// One piece for the recorder.
fn deliver(port: &MessagePort, piece: [&[f32]; 2]) {
    let planes: Array = piece.map(Float32Array::from).iter().collect();
    let buffers: Array = planes.iter().map(|p| p.unchecked_into::<Float32Array>().buffer()).collect();
    let _ = port.post_message_with_transferable(&planes, &buffers);
}

thread_local!(static WORKER: RefCell<Worker> = RefCell::default());

fn gains(message: &JsValue) -> Vec<f32> {
    let values = Array::from(&get(message, "gains"));
    (0..values.length()).map(|i| values.get(i).as_f64().unwrap_or(0.0) as f32).collect()
}

fn fold(message: &JsValue, rate: u32, code: u32) -> Result<Fold, JsValue> {
    let irs = Float32Array::from(get(message, "irs"));
    if number(message, "irRate") as u32 != rate {
        return Err("The speaker set has another sample rate than the track.".into());
    }
    let layout = layouts::by_code(code).ok_or("Unknown speaker layout.")?;
    let count = layout.channels.len();
    let samples = irs.length() as usize;
    if samples % (2 * count) != 0 {
        return Err("The speaker set has the wrong number of channels.".into());
    }
    Ok(Fold::read(
        BLOCK,
        f64::from(rate),
        samples,
        samples / (2 * count),
        count,
        layout.fold_centre(),
        &layout.fold_lfes(),
        |at, pair| {
            irs.subarray(at as u32, (at + pair.len()) as u32).copy_to(pair);
        },
    )?)
}

impl Worker {
    fn fail(&mut self, error: &str) {
        self.player = None;
        self.flush();
        post(&object([("error", error.into())]));
    }

    /// Take back everything the audio thread still holds.
    fn flush(&mut self) {
        self.epoch += 1;
        self.ended = false;
        if let Some(port) = &self.port {
            let _ = port.post_message(&JsValue::NULL);
        }
    }

    fn pump(&mut self) {
        let (Some(player), Some(port)) = (&mut self.player, &self.port) else { return };
        while !self.ended {
            let Some(block) = self.free.pop() else {
                // Every block is on its way: time for the long part.
                if let Err(e) = player.prepare() {
                    self.fail(&e);
                }
                return;
            };
            let [left, right] = &mut self.scratch;
            match player.render(left, right) {
                Ok(Some(frames)) => {
                    block.subarray(0, BLOCK as u32).copy_from(left);
                    block.subarray(BLOCK as u32, 2 * BLOCK as u32).copy_from(right);
                    self.sent.push_back((self.epoch, frames));
                    let _ = port.post_message_with_transferable(&block, &Array::of1(&block.buffer()));
                }
                Ok(None) => {
                    self.free.push(block);
                    self.ended = true;
                    if self.sent.is_empty() {
                        post(&object([("ended", true.into())]));
                    }
                }
                Err(e) => {
                    self.free.push(block);
                    return self.fail(&e);
                }
            }
        }
    }

    /// The audio thread is done with its oldest block and starts the next.
    fn returned(&mut self, block: Float32Array) {
        // What a seek took back was not heard.
        if let (Some((port, _, tape)), Some((epoch, _))) = (&mut self.tape, self.sent.front()) {
            if *epoch == self.epoch {
                tape.push(*epoch, |ear, into| {
                    let at = (ear * BLOCK) as u32;
                    block.subarray(at, at + BLOCK as u32).copy_to(into);
                });
                tape.drain(|piece| deliver(port, piece));
            }
        }
        self.free.push(block);
        self.sent.pop_front();
        self.show();
        if self.ended && self.sent.is_empty() {
            // The last block has been heard.
            post(&object([("ended", true.into())]));
        }
        self.pump();
    }

    fn show(&mut self) {
        let Some((epoch, frames)) = self.sent.front() else { return };
        self.unshown += 1;
        if *epoch != self.epoch || (!self.visible && self.unshown < HIDDEN_BLOCKS) {
            return;
        }
        self.unshown = 0;
        // Per moment how many values follow: position, speakers, then object,
        // right, front, up, size.
        let mut values = Vec::new();
        for frame in frames.iter().take(if self.visible { FRAMES } else { 1 }) {
            let start = values.len();
            values.extend([0.0, frame.seconds as f32]);
            if self.visible {
                values.extend(frame.speakers);
                values.extend(frame.dots.iter().flat_map(|d| [d.object as f32, d.at[0], d.at[1], d.at[2], d.size]));
            }
            values[start] = (values.len() - start - 1) as f32;
        }
        let values = Float32Array::from(&values[..]);
        let _ = scope().post_message_with_transfer(&object([("frames", values.clone().into())]), &Array::of1(&values.buffer()));
    }

    fn start_tape(&mut self, port: MessagePort, rate: u32, gain: f32) {
        self.end_tape();
        self.tape = Some((port, rate, Tape::new(rate, gain)));
    }

    fn end_tape(&mut self) {
        if let Some((port, _, tape)) = self.tape.take() {
            tape.finish(|piece| deliver(&port, piece));
            let _ = port.post_message(&JsValue::NULL);
            post(&object([("taped", true.into())]));
        }
    }

    fn connect(&mut self, port: MessagePort) {
        // Blocks still with the last track's node are not this one's.
        if let Some(old) = self.port.take() {
            old.set_onmessage(None);
            old.close();
        }
        let on_block = Closure::<dyn FnMut(MessageEvent)>::new(|e: MessageEvent| {
            WORKER.with_borrow_mut(|w| w.returned(e.data().unchecked_into()));
        });
        port.set_onmessage(Some(on_block.into_js_value().unchecked_ref()));
        self.port = Some(port);
        self.sent.clear();
        self.free = (0..BLOCKS).map(|_| Float32Array::new_with_length(2 * BLOCK as u32)).collect();
        self.scratch = [vec![0.0; BLOCK], vec![0.0; BLOCK]];
    }

    fn open(&mut self, message: &JsValue) -> Result<(), JsValue> {
        let mut disk = Disk::new(get(message, "file").unchecked_into())?;
        let media = media::open(&mut disk)?;
        let exports = self.exports.clone().ok_or("The decoder is not loaded.")?;
        let seconds = media.units.len() as f64 * media::UNIT as f64 / f64::from(media.rate);
        let units = media.units.len();
        let decoder = OpenJoc::new(exports, disk, media.units, &get(message, "config").unchecked_into())?;
        self.rate = media.rate;
        self.layout = Array::from(&get(message, "config")).get(1).as_f64().unwrap_or(-1.0) as u32;
        let output_rate = number(message, "rate") as u32;
        if self.tape.as_ref().is_some_and(|(_, rate, _)| *rate != output_rate) {
            // A file has one sample rate.
            self.end_tape();
        }
        let mut player = Player::new(
            decoder,
            units,
            media.rate,
            output_rate,
            fold(message, media.rate, self.layout)?,
            gains(message),
        );
        player.seek(number(message, "at"))?;
        self.flush();
        self.player = Some(player);
        self.visible = get(message, "visible").is_truthy();
        self.pump();
        let Some(player) = &self.player else { return Ok(()) };
        let known = |name: &'static str| match player.decoder.value(name) as u32 {
            NONE => 0,
            n => n,
        };
        post(&object([
            ("opened", true.into()),
            ("seconds", seconds.into()),
            ("objects", known("object_count").into()),
            ("complexity", known("complexity_index").into()),
            ("latency", known("latency_samples").into()),
        ]));
        Ok(())
    }

    fn command(&mut self, message: &JsValue) -> Result<(), JsValue> {
        match get(message, "cmd").as_string().as_deref() {
            Some("gains") => {
                if let Some(p) = &mut self.player {
                    p.set_gains(&gains(message));
                }
            }
            Some("irs") if self.player.is_some() => {
                let fold = fold(message, self.rate, self.layout)?;
                if let Some(p) = &mut self.player {
                    p.set_fold(fold);
                }
            }
            Some("seek") if self.player.is_some() => {
                self.flush();
                if let Some(p) = &mut self.player {
                    p.seek(number(message, "at"))?;
                }
                self.pump();
            }
            Some("tape") => {
                let gain = number(message, "gain") as f32;
                match get(message, "port").dyn_into::<MessagePort>() {
                    Ok(port) => self.start_tape(port, number(message, "rate") as u32, gain),
                    Err(_) => {
                        if let Some((_, _, tape)) = &mut self.tape {
                            tape.set_gain(gain);
                        }
                    }
                }
            }
            Some("untape") => self.end_tape(),
            Some("visible") => self.visible = get(message, "on").is_truthy(),
            Some("stats") => {
                if let Some(p) = &self.player {
                    post(&object([("stats", p.decoder.stats().into())]));
                }
            }
            _ => {}
        }
        Ok(())
    }
}

/// Format and tags of a file, for the library.
fn probe(message: &JsValue) -> Result<Object, JsValue> {
    let mut disk = Disk::new(get(message, "file").unchecked_into())?;
    let Media { container, codec, rate, channels, bitrate, nominal, seconds, tags, units: _ } = media::open(&mut disk)?;
    let found = object([
        ("container", container.into()),
        ("codec", codec.into()),
        ("sampleRate", rate.into()),
        ("channels", channels.into()),
        ("bitrate", bitrate.into()),
        ("nominalBitrate", nominal.into()),
        ("durationSec", seconds.into()),
        ("trackNo", tags.track.into()),
    ]);
    for (key, value) in [
        ("title", tags.title), ("artist", tags.artist), ("album", tags.album), ("genre", tags.genre),
        ("year", tags.year), ("composer", tags.composer),
    ] {
        if !value.is_empty() {
            Reflect::set(&found, &key.into(), &value.into())?;
        }
    }
    if !tags.art.is_empty() {
        Reflect::set(&found, &"art".into(), &Uint8Array::from(&tags.art[..]))?;
    }
    Ok(found)
}

/// Covers come at up to 3000 pixels a side, 36 MB once decoded; the page shows
/// 190. The picture as it is if the browser cannot read it.
async fn shrink_art(found: &Object) -> Result<(), JsValue> {
    const SIDE: u32 = 400;
    let art = get(found, "art");
    if !art.is_object() {
        return Ok(());
    }
    let make = |class: &str, arguments: &Array| {
        Reflect::construct(&get(&js_sys::global(), class).dyn_into::<Function>()?, arguments)
    };
    let call = |of: &JsValue, name: &str, arguments: &Array| get(of, name).dyn_into::<Function>()?.apply(of, arguments);
    let whole = make("Blob", &Array::of1(&Array::of1(&art)))?;
    let size = object([("resizeWidth", SIDE.into()), ("resizeHeight", SIDE.into()), ("resizeQuality", "high".into())]);
    let bitmap = call(&js_sys::global(), "createImageBitmap", &Array::of2(&whole, &size))?;
    let bitmap = JsFuture::from(bitmap.unchecked_into::<js_sys::Promise>()).await?;
    let canvas = make("OffscreenCanvas", &Array::of2(&SIDE.into(), &SIDE.into()))?;
    let context = call(&canvas, "getContext", &Array::of1(&"2d".into()))?;
    call(&context, "drawImage", &Array::of3(&bitmap, &0.into(), &0.into()))?;
    let _ = call(&bitmap, "close", &Array::new());
    let kind = object([("type", "image/jpeg".into()), ("quality", 0.9.into())]);
    let small = call(&canvas, "convertToBlob", &Array::of1(&kind))?;
    let small = JsFuture::from(small.unchecked_into::<js_sys::Promise>()).await?;
    Reflect::set(found, &"art".into(), &small)?;
    Ok(())
}

async fn load_decoder(url: String) -> Result<JsValue, JsValue> {
    let fetch: Function = get(&js_sys::global(), "fetch").unchecked_into();
    let response = JsFuture::from(fetch.call1(&JsValue::NULL, &url.into())?.unchecked_into::<js_sys::Promise>()).await?;
    if !get(&response, "ok").is_truthy() {
        return Err("The Spatial decoder could not be downloaded.".into());
    }
    let clock = Closure::<dyn Fn() -> f64>::new(|| scope().performance().map_or(0.0, |p| p.now()));
    let env = object([("openjoc_wasm_clock_now_ms", clock.into_js_value())]);
    let result = JsFuture::from(WebAssembly::instantiate_streaming(
        &js_sys::Promise::resolve(&response),
        &object([("env", env.into())]),
    ))
    .await?;
    Ok(get(&get(&result, "instance"), "exports"))
}

async fn open(message: JsValue, number: u32) {
    let loaded = WORKER.with_borrow(|w| w.exports.is_some());
    let exports = if loaded { None } else { Some(load_decoder(get(&message, "decoder").as_string().unwrap_or_default()).await) };
    WORKER.with_borrow_mut(|w| {
        match exports {
            Some(Ok(exports)) => {
                w.exports.get_or_insert(exports);
            }
            Some(Err(e)) => return w.fail(&text(&e)),
            None => {}
        }
        if w.opens == number {
            if let Err(e) = w.open(&message) {
                w.fail(&text(&e));
            }
        }
    });
}

/// Handle one message of the page.
#[wasm_bindgen]
pub fn message(message: JsValue) {
    match get(&message, "cmd").as_string().as_deref() {
        Some("open") => {
            let number = WORKER.with_borrow_mut(|w| {
                if let Ok(port) = get(&message, "port").dyn_into::<MessagePort>() {
                    w.connect(port);
                }
                w.opens += 1;
                w.opens
            });
            spawn_local(open(message, number));
        }
        Some("probe") => {
            let found = probe(&message).unwrap_or_else(|e| object([("probeError", text(&e).into())]));
            spawn_local(async move {
                let _ = shrink_art(&found).await;
                post(&object([("probe", get(&message, "key")), ("found", found.into())]));
            });
        }
        _ => WORKER.with_borrow_mut(|w| {
            if let Err(e) = w.command(&message) {
                w.fail(&text(&e));
            }
        }),
    }
}
